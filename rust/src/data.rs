//! data(), pace, branches, fixed_cost, plan_info, insights, read_config, model_fit, session_detail.
use crate::obj;

use crate::change::change;
use crate::config::{agent_name, App, Ctx, ALL, OTHERS, SOURCES};
use crate::db::{self, f, s, SqlArg};
use crate::ingest::{known_agent_meta, maybe_ingest, walk_files};
use crate::limits;
use crate::paths::{self, tenv, Paths};
use crate::prices::{
    cost_expr_for, cost_terms_for, guessed_indices, load_prices, price_of, py_float, qualify,
    unpriced_indices,
};
use crate::pyfmt::*;
use crate::recs::{self, Rec};
use crate::timeutil::{self, parse_date};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

pub const CTX_LIMIT: i64 = 300_000;
pub const LIVE_MIN: i64 = 20;
pub(crate) const SESSIONS_SHOWN: usize = 60;

pub fn fmt_tok(ctx: &Ctx, app: &App, n: f64) -> String {
    let n = if n == 0.0 { 0.0 } else { n };
    if n >= 999.95e6 {
        format!("{}B", ctx.fnum(app, n / 1e9, 1))
    } else if n >= 999.5e3 {
        format!("{}M", ctx.fnum(app, n / 1e6, 1))
    } else if n >= 1e3 {
        format!("{:.0}K", n / 1e3)
    } else {
        (n as i64).to_string()
    }
}

// ---------------------------------------------------------------- pace

/// This month so far, where it ends at the pace of the last 7 full days, and last month for comparison.
pub(crate) fn first_day(con: &Connection) -> Result<Option<NaiveDate>, String> {
    let rows = db::q(con, "SELECT MIN(day) d FROM msgs WHERE day<>''", &[])?;
    Ok(rows
        .first()
        .and_then(|r| r.get("d"))
        .and_then(|v| v.as_str())
        .and_then(parse_date))
}

/// A number of tokens written as a number or as text ("200000", "200k", "1m"); anything else is unset.
fn token_count(v: &Value) -> Option<i64> {
    let n = match v {
        Value::String(t) => {
            let t = t.trim().to_ascii_lowercase();
            let (digits, unit) = match t.strip_suffix('k') {
                Some(d) => (d, 1e3),
                None => t.strip_suffix('m').map_or((t.as_str(), 1.0), |d| (d, 1e6)),
            };
            digits.trim().parse::<f64>().ok()? * unit
        }
        v => v.as_f64()?,
    };
    (n.is_finite() && n >= 1.0).then_some(n as i64)
}

/// The autocompact limit the user configured, if any.
fn compact_limit(app: &App) -> Option<i64> {
    read_config(app)
        .get("autoCompactWindow")
        .and_then(num_i)
        .filter(|n| *n > 0)
}

pub fn pace(
    con: &Connection,
    _ctx: &Ctx,
    _app: &App,
    c_expr: &str,
    cw_cond: &str,
    ca: &[SqlArg],
    now: Option<chrono::NaiveDateTime>,
) -> Result<Obj, String> {
    let now = now.unwrap_or_else(timeutil::local_naive_now);
    let today = now.date();
    let first = today.with_day(1).unwrap();
    let prev_first = (first - Duration::days(1)).with_day(1).unwrap();
    let next_first = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1).unwrap()
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1).unwrap()
    };
    let days_in = (next_first - first).num_days();
    let mut pa: Vec<SqlArg> = vec![s(&(today - Duration::days(60))
        .format("%Y-%m-%d")
        .to_string())];
    pa.extend(ca.iter().cloned());
    let rows = db::q(
        con,
        &format!(
            "SELECT day, SUM({}) cost FROM msgs WHERE day >= ?{} GROUP BY day",
            c_expr, cw_cond
        ),
        &pa,
    )?;
    let by: Vec<(String, f64)> = rows
        .iter()
        .map(|r| (str_of(r, "day"), f_of(r, "cost")))
        .collect();
    let cost = |d: NaiveDate| -> f64 {
        let key = d.format("%Y-%m-%d").to_string();
        by.iter()
            .find(|(day, _)| *day == key)
            .map(|(_, v)| *v)
            .unwrap_or(0.0)
    };
    let mut mtd_before = 0.0f64;
    for i in 0..(today - first).num_days() {
        mtd_before += cost(first + Duration::days(i));
    }
    // days before the first record are unknown, not free
    let since = first_day(con)?;
    let mut rate_sum = 0.0f64;
    for i in 1..=7 {
        rate_sum += cost(today - Duration::days(i));
    }
    let known = since.map_or(7, |d| (today - d).num_days().clamp(1, 7));
    let rate = rate_sum / known as f64;
    let proj = mtd_before + cost(today).max(rate) + rate * (days_in - today.day() as i64) as f64;
    let mut la: Vec<SqlArg> = vec![
        s(&prev_first.format("%Y-%m-%d").to_string()),
        s(&first.format("%Y-%m-%d").to_string()),
    ];
    la.extend(ca.iter().cloned());
    let last_row = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE day >= ? AND day < ?{}",
            c_expr, cw_cond
        ),
        &la,
    )?;
    let last_val = if since.is_some_and(|d| d > prev_first) {
        Value::Null
    } else {
        last_row
            .first()
            .and_then(|r| r.get("c"))
            .cloned()
            .unwrap_or(val_i(0))
    };
    let mut out = Obj::new();
    out.insert("month".to_string(), val_f(mtd_before + cost(today)));
    out.insert("proj".to_string(), val_f(proj));
    out.insert("rate".to_string(), val_f(rate));
    out.insert("last_month".to_string(), last_val);
    out.insert(
        "month_name".to_string(),
        val_s(&first.format("%Y-%m").to_string()),
    );
    out.insert("odd".to_string(), Value::Null);
    let cutoff = (today - Duration::days(7)).format("%Y-%m-%d").to_string();
    let mut past: Vec<f64> = by
        .iter()
        .filter(|(d, v)| d.as_str() < cutoff.as_str() && *v > 0.01)
        .map(|(_, v)| *v)
        .collect();
    past.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if past.len() >= 10 {
        let med = past[past.len() / 2];
        let p90 = past[(past.len() - 1).min((past.len() as f64 * 0.9) as usize)];
        let bar = (2.0 * med).max(p90).max(1.0);
        let mut odd: Vec<(f64, NaiveDate)> = Vec::new();
        for i in 0..7 {
            let d = today - Duration::days(i);
            let c = cost(d);
            if c > bar {
                odd.push((c / med, d));
            }
        }
        if !odd.is_empty() {
            let mut best = odd[0];
            for x in odd.iter().skip(1) {
                if x.0 > best.0
                    || (x.0 == best.0
                        && x.1.format("%Y-%m-%d").to_string()
                            > best.1.format("%Y-%m-%d").to_string())
                {
                    best = *x;
                }
            }
            let (ratio, d) = best;
            let mut ta: Vec<SqlArg> = vec![s(&d.format("%Y-%m-%d").to_string())];
            ta.extend(ca.iter().cloned());
            let top = db::q(
                con,
                &format!(
                    "SELECT m.session, t.title, SUM({}) cost FROM msgs m LEFT JOIN titles t ON t.session = m.session WHERE m.day = ?{} GROUP BY m.session ORDER BY cost DESC LIMIT 1",
                    qualify(c_expr, "m.model"),
                    cw_cond.replace("client", "m.client").replace("src", "m.src")
                ),
                &ta,
            )?;
            let top = top.into_iter().next();
            let odd_obj = obj! {
                "day" => val_s(&d.format("%Y-%m-%d").to_string()),
                "cost" => val_f(cost(d)),
                "median" => val_f(med),
                "ratio" => val_f(ratio),
                "session" => top.as_ref().and_then(|r| r.get("session")).cloned().unwrap_or(Value::Null),
                "title" => top.as_ref().and_then(|r| r.get("title")).cloned().unwrap_or(Value::Null),
                "session_cost" => top.as_ref().and_then(|r| r.get("cost")).cloned().unwrap_or(val_i(0)),
            };
            out.insert("odd".to_string(), odd_obj);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- branches

fn task_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| {
        FancyRegex::new(
            // ENG-123 anywhere, eng-123 at the start of a segment, or a number on its own
            r"(?<![A-Za-z0-9])([A-Z][A-Z0-9]+-[0-9]+)(?![0-9])|(?:^|/)([a-z][a-z0-9]+-[0-9]+)(?![A-Za-z0-9])|(?<![^/_#-])([0-9]{3,})(?![^/_#-])",
        )
        .unwrap()
    })
}

// words that open a branch name and are not a tracker's prefix
const NOT_A_PREFIX: [&str; 9] = [
    "bug", "feat", "feature", "fix", "hotfix", "issue", "release", "task", "version",
];

pub fn task_of(branch: &str) -> Option<String> {
    for caps in task_re().captures_iter(branch).flatten() {
        if let Some(m) = caps.get(1) {
            return Some(m.as_str().to_string());
        }
        if let Some(m) = caps.get(2) {
            let (prefix, number) = m.as_str().rsplit_once('-')?;
            return Some(if NOT_A_PREFIX.contains(&prefix) {
                number.to_string()
            } else {
                m.as_str().to_uppercase()
            });
        }
        let m = caps.get(3)?;
        // 2026-09 is a date, not ticket 2026
        let month = branch[m.end()..]
            .strip_prefix('-')
            .and_then(|r| r.get(..2))
            .and_then(|r| r.parse::<u8>().ok());
        let year =
            m.as_str().len() == 4 && (m.as_str().starts_with("19") || m.as_str().starts_with("20"));
        if !(year && month.is_some_and(|n| (1..=12).contains(&n))) {
            return Some(m.as_str().to_string());
        }
    }
    None
}

fn git_branch_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let br = r#"[^\s;&|)'"]+"#;
        // Python's \w is alphanumeric + underscore (no combining marks); Rust's \w also matches marks.
        let pat = format!(
            concat!(
                r#"(?:^|[;&|(\n]\s*)git\s+(?:-C\s+(?P<dir>\S+)\s+)?(?:"#,
                r#"(?:switch|checkout)(?:\s+-[qfm]+|\s+--(?:quiet|force|merge|no-track|track)\b)*\s+-[qf]*[cCbB]\s+["']?(?P<new>{br})"#,
                r#"|switch(?:\s+-[qfm]+|\s+--[\p{{L}}\p{{N}}_-]+)*\s+(?:-t\s+)?["']?(?:origin/)?(?P<sw>{br})"#,
                r#"|checkout(?:\s+-[qf]+)*\s+(?:-t\s+|--track\s+)?["']?(?:origin/)?(?P<co>(?:feature|feat|fix|bugfix|hotfix|release|task|chore|refactor|docs|test)/{br})"#,
                r#"|worktree\s+add\s+(?:-\S+\s+)*?-[bB]\s+(?P<wt>{br})"#,
                r#"|branch\s+-[mM]\s+(?:[^\s;&|)]+[ \t]+)?["']?(?P<mv>{br})"#,
                r#"|push(?:\s+-\S+)*\s+[\p{{L}}\p{{N}}_][\p{{L}}\p{{N}}_.-]*\s+(?:HEAD:)?(?P<push>{br}))"#
            ),
            br = br
        );
        Regex::new(&pat).expect("git branch regex")
    })
}

fn cd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?:^|[;&|(\n]\s*)cd\s+("[^"]*"|'[^']*'|[^\s;&|)]+)"#).unwrap())
}

const BRANCH_WEIGHT: [(&str, i64); 6] = [
    ("new", 3),
    ("wt", 3),
    ("mv", 3),
    ("sw", 2),
    ("co", 2),
    ("push", 1),
];
const DEFAULT_BRANCHES: [&str; 6] = ["main", "master", "develop", "development", "trunk", "HEAD"];

fn re_fullmatch(pat: &str, s: &str) -> bool {
    // compiled once each: this runs for every git command of every session
    static SEEN: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Regex>>> =
        OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    seen.entry(pat.to_string())
        .or_insert_with(|| Regex::new(&format!(r"\A(?:{})\z", pat)).unwrap())
        .is_match(s)
}

/// Git accepts almost any name for a branch it is told to create; `$` and friends are a shell variable.
fn not_a_new_branch(b: &str) -> bool {
    b.starts_with('-')
        || b.contains([
            '$', '`', '<', '>', '{', '}', '~', '^', ':', '?', '*', '[', '\\',
        ])
        || b.contains("..")
        || DEFAULT_BRANCHES.contains(&b)
}

fn not_a_branch(b: &str) -> bool {
    if b.starts_with('-')
        || b.starts_with("origin/")
        || b.starts_with("refs/tags/")
        || DEFAULT_BRANCHES.contains(&b)
    {
        return true;
    }
    if !re_fullmatch(r"[\p{L}\p{N}_./-]+", b) {
        return true;
    }
    if re_fullmatch(r"[0-9a-f]{7,40}", b) {
        return true;
    }
    if re_fullmatch(r".*\.[A-Za-z]{1,5}", b) {
        return true;
    }
    re_fullmatch(r"v?\d+(?:\.\d+)+(?:[-.][\p{L}\p{N}_.]+)?", b)
}

fn repo_name(path: &str) -> Option<String> {
    let path = path
        .trim_matches(|c| c == '\'' || c == '"')
        .trim_end_matches(['/', '\\']);
    let name = paths::basename(path);
    if name.is_empty()
        || path.starts_with('$')
        || path.starts_with('-')
        || [".", "..", "~"].contains(&name.as_str())
    {
        None
    } else {
        Some(name)
    }
}

/// Branch a session worked on when it ran outside a git repo, by weight, and the latest on a tie.
pub fn branches_from_commands(cmds: &[String]) -> (Option<String>, HashSet<String>) {
    let mut seen: Vec<(String, (i64, i64))> = Vec::new();
    let mut repos: Vec<(String, HashSet<String>)> = Vec::new();
    for (i, cmd) in cmds.iter().enumerate() {
        let rx = git_branch_re();
        for caps in rx.captures_iter(cmd) {
            let mut kind = "";
            let mut b = "";
            for (k, _) in BRANCH_WEIGHT {
                if let Some(m) = caps.name(k) {
                    kind = k;
                    b = m.as_str();
                    break;
                }
            }
            if kind.is_empty() {
                continue;
            }
            // deleting a remote branch, or pushing a tag, is not working on it
            let words = caps.get(0).map_or("", |m| m.as_str());
            if kind == "push"
                && (b == "tag"
                    || words
                        .split_whitespace()
                        .any(|w| w == "--delete" || w == "-d"))
            {
                continue;
            }
            let b = b.strip_prefix("refs/heads/").unwrap_or(b).to_string();
            let creates = ["new", "wt", "mv"].contains(&kind);
            if if creates {
                not_a_new_branch(&b)
            } else {
                not_a_branch(&b)
            } {
                continue;
            }
            let weight = BRANCH_WEIGHT
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, w)| *w)
                .unwrap_or(0);
            let m0 = caps.get(0).map(|m| m.start()).unwrap_or(0);
            if let Some(e) = seen.iter_mut().find(|(name, _)| *name == b) {
                e.1 = (e.1 .0 + weight, i as i64);
            } else {
                seen.push((b.clone(), (weight, i as i64)));
            }
            let dir = caps.name("dir").map(|m| m.as_str()).unwrap_or("");
            let mut cd_last = String::new();
            if let Some(cd) = cd_re().captures_iter(&cmd[..m0]).last() {
                if let Some(g) = cd.get(1) {
                    cd_last = g.as_str().to_string();
                }
            }
            let src = if !dir.is_empty() {
                dir.to_string()
            } else {
                cd_last
            };
            if let Some(repo) = repo_name(&src) {
                if let Some(e) = repos.iter_mut().find(|(name, _)| *name == b) {
                    e.1.insert(repo);
                } else {
                    let mut set = HashSet::new();
                    set.insert(repo);
                    repos.push((b.clone(), set));
                }
            }
        }
    }
    if seen.is_empty() {
        return (None, HashSet::new());
    }
    let mut best = &seen[0];
    for e in seen.iter().skip(1) {
        if e.1 > best.1 {
            best = e;
        }
    }
    let b = best.0.clone();
    let rs = repos
        .iter()
        .find(|(name, _)| *name == b)
        .map(|(_, s)| s.clone())
        .unwrap_or_default();
    (Some(b), rs)
}

/// The folder holding `.git` above `path`, when it is still on disk; otherwise `path` itself.
pub(crate) fn repo_root(path: &str) -> String {
    let p = std::path::Path::new(path);
    let root = p
        .is_dir()
        .then(|| p.ancestors().find(|a| a.join(".git").exists()))
        .flatten()
        .map(|a| a.to_string_lossy().into_owned());
    root.as_deref()
        .unwrap_or(path)
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

struct BranchRaw {
    branch: String,
    project: String,
    client: Value,
    cost: f64,
    sids: Vec<String>,
    first: String,
    last: String,
    repos: Option<HashSet<String>>,
}

fn split_sids(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => s.split(',').map(|x| x.to_string()).collect(),
        Value::Null => vec!["".to_string()],
        other => py_str_value(other)
            .split(',')
            .map(|x| x.to_string())
            .collect(),
    }
}

/// The branch, and its folders, of the sessions that logged none but typed it in a git command.
pub(crate) fn guessed_branches(
    con: &Connection,
    ids: &[Value],
) -> Result<HashMap<String, (String, HashSet<String>)>, String> {
    let mut cmds: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in ids.chunks(500) {
        let ph = vec!["?"; chunk.len()].join(",");
        let args: Vec<SqlArg> = chunk.iter().map(db::from_json).collect();
        let sql = format!(
            "SELECT session, input_head FROM tools WHERE name IN ('Bash','PowerShell') AND input_head LIKE '%git %' AND session IN ({}) ORDER BY rowid",
            ph
        );
        for r in db::q(con, &sql, &args)? {
            cmds.entry(str_of(&r, "session"))
                .or_default()
                .push(str_of(&r, "input_head"));
        }
    }
    Ok(cmds
        .into_iter()
        .filter_map(|(sid, list)| {
            let (branch, repos) = branches_from_commands(&list);
            Some((sid, (branch?, repos)))
        })
        .collect())
}

/// Cost by git branch: whoever works with tickets in branch names sees tasks; everyone else, branches.
pub fn branches(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    c_expr: &str,
) -> Result<Vec<Obj>, String> {
    let raw_rows = db::q(
        con,
        &format!(
            "SELECT branch, project, client, SUM({}) cost, GROUP_CONCAT(DISTINCT session) sids, MIN(day) first, MAX(day) last FROM msgs WHERE branch IS NOT NULL AND branch NOT IN ('', 'HEAD') AND {} GROUP BY branch, project, client",
            c_expr, w
        ),
        a,
    )?;
    let loose = db::q(
        con,
        &format!(
            "SELECT session, MIN(project) project, MIN(client) client, SUM({}) cost, MIN(day) first, MAX(day) last FROM msgs WHERE (branch IS NULL OR branch IN ('', 'HEAD')) AND {} AND session NOT IN (SELECT session FROM msgs WHERE session IS NOT NULL AND branch IS NOT NULL AND branch NOT IN ('', 'HEAD') AND {}) GROUP BY session",
            c_expr, w, w
        ),
        &[a, a].concat(),
    )?;
    let mut raw: Vec<BranchRaw> = raw_rows
        .iter()
        .map(|r| BranchRaw {
            branch: str_of(r, "branch"),
            project: str_of(r, "project"),
            client: r.get("client").cloned().unwrap_or(Value::Null),
            cost: f_of(r, "cost"),
            sids: split_sids(r.get("sids").unwrap_or(&Value::Null)),
            first: str_of(r, "first"),
            last: str_of(r, "last"),
            repos: None,
        })
        .collect();
    if !loose.is_empty() {
        let ids: Vec<Value> = loose
            .iter()
            .map(|r| r.get("session").cloned().unwrap_or(Value::Null))
            .collect();
        let mut guessed = guessed_branches(con, &ids)?;
        for r in &loose {
            if let Some((b, repos)) = guessed.remove(&str_of(r, "session")) {
                raw.push(BranchRaw {
                    branch: b,
                    project: str_of(r, "project"),
                    client: r.get("client").cloned().unwrap_or(Value::Null),
                    cost: f_of(r, "cost"),
                    sids: split_sids(r.get("session").unwrap_or(&Value::Null)),
                    first: str_of(r, "first"),
                    last: str_of(r, "last"),
                    repos: Some(repos),
                });
            }
        }
    }
    struct Group {
        task: Option<String>,
        repos: HashSet<String>,
        clients: HashSet<String>,
        sids: HashSet<String>,
        branches: HashSet<String>,
        cost: f64,
        first: String,
        last: String,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut keys: Vec<(String, String)> = Vec::new(); // ("t"/"b", value)
    let folders: Vec<(&str, String)> = raw
        .iter()
        .filter(|r| r.repos.is_none())
        .map(|r| (r.branch.as_str(), repo_root(&r.project)))
        .collect();
    for r in &raw {
        let task = task_of(&r.branch);
        let root = repo_root(&r.project);
        // a folder that is gone cannot be asked for its root: inside another one of the branch, it is part of it
        let inside = folders.iter().any(|(b, f)| {
            *b == r.branch
                && root
                    .strip_prefix(f.as_str())
                    .is_some_and(|x| x.starts_with('/'))
        });
        let repo = paths::basename(&root);
        let tag = if task.is_some() { "t" } else { "b" };
        let mut key_val = task.clone().unwrap_or_else(|| r.branch.clone());
        // every GitHub or GitLab repository numbers its own issues
        if task
            .as_ref()
            .is_some_and(|t| t.bytes().all(|c| c.is_ascii_digit()))
        {
            key_val = format!("{key_val}\n{}", py_str_value(&r.client));
        }
        let pos = keys.iter().position(|(t, v)| *t == tag && *v == key_val);
        let idx = match pos {
            Some(i) => i,
            None => {
                keys.push((tag.to_string(), key_val));
                groups.push(Group {
                    task: task.clone(),
                    repos: HashSet::new(),
                    clients: HashSet::new(),
                    sids: HashSet::new(),
                    branches: HashSet::new(),
                    cost: 0.0,
                    first: r.first.clone(),
                    last: r.last.clone(),
                });
                groups.len() - 1
            }
        };
        let g = &mut groups[idx];
        if let Some(rs) = &r.repos {
            g.repos.extend(rs.iter().cloned());
        } else if inside {
        } else if !repo.is_empty() {
            g.repos.insert(repo);
        } else {
            g.repos.insert(String::new());
        }
        g.branches.insert(r.branch.clone());
        if py_truthy(&r.client) && r.client != val_s(OTHERS) {
            g.clients.insert(py_str_value(&r.client));
        }
        g.sids.extend(r.sids.iter().cloned());
        g.cost += r.cost;
        if !r.first.is_empty() && (g.first.is_empty() || r.first < g.first) {
            g.first = r.first.clone();
        }
        if r.last > g.last {
            g.last = r.last.clone();
        }
    }
    let mut rows: Vec<Obj> = Vec::new();
    for g in groups {
        let mut br: Vec<String> = g.branches.into_iter().collect();
        br.sort();
        let branch = if br.len() == 1 {
            br[0].clone()
        } else {
            br.join(", ")
        };
        let mut repos: Vec<String> = g.repos.into_iter().collect();
        repos.sort();
        let mut clients: Vec<String> = g.clients.into_iter().collect();
        clients.sort();
        let has_task = g.task.is_some();
        let task = g.task.clone().unwrap_or_default();
        let row = obj! {
            "branch" => val_s(&branch),
            "task" => if has_task { val_s(&task) } else { Value::Null },
            "repos" => Value::Array(repos.into_iter().map(|x| val_s(&x)).collect()),
            "clients" => Value::Array(clients.into_iter().map(|x| val_s(&x)).collect()),
            "cost" => val_f(g.cost),
            "first" => if g.first.is_empty() { Value::Null } else { val_s(&g.first) },
            "last" => if g.last.is_empty() { Value::Null } else { val_s(&g.last) },
            "sessions" => val_i(g.sids.len() as i64),
        };
        if let Value::Object(m) = row {
            rows.push(m);
        }
    }
    rows.sort_by(|x, y| {
        f_of(y, "cost")
            .partial_cmp(&f_of(x, "cost"))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows.truncate(200);
    if !rows.is_empty() {
        let from_commands: HashSet<&str> = raw
            .iter()
            .filter(|r| r.repos.is_some())
            .flat_map(|r| r.sids.iter().map(String::as_str))
            .collect();
        let without = db::q(
            con,
            &format!(
                "SELECT session, SUM({}) cost, MAX(day) last FROM msgs WHERE (branch IS NULL OR branch IN ('', 'HEAD')) AND {} GROUP BY session",
                c_expr, w
            ),
            a,
        )?;
        let (mut cost, mut sessions, mut last) = (0.0, 0i64, String::new());
        for r in &without {
            if !from_commands.contains(str_of(r, "session").as_str()) {
                cost += f_of(r, "cost");
                sessions += 1;
                last = last.max(str_of(r, "last"));
            }
        }
        if cost >= 0.005 {
            let row = obj! {
                "branch" => val_s(""),
                "none" => Value::Bool(true),
                "task" => Value::Null,
                "repos" => Value::Array(Vec::new()),
                "clients" => Value::Array(Vec::new()),
                "cost" => val_f(cost),
                "first" => Value::Null,
                "last" => val_s(&last),
                "sessions" => val_i(sessions),
            };
            if let Value::Object(m) = row {
                rows.push(m);
            }
        }
    }
    let _ = ctx;
    let _ = app;
    Ok(rows)
}

// ---------------------------------------------------------------- CLAUDE.md and fixed cost

fn import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)(?:^|\s)@([\w~./\\:-]*[\w/\\-])").unwrap())
}

/// Size of a CLAUDE.md plus the files it pulls in with @path lines (Claude Code inlines them).
pub fn claude_md_chars(paths: &Paths, path: &str, depth: i32) -> i64 {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return 0,
    };
    let text = decode_text_lossy(&bytes);
    let mut n = clen(&text) as i64;
    if depth < 3 {
        // Claude Code does not follow an @path quoted as code or commented out
        static QUOTED: OnceLock<Regex> = OnceLock::new();
        let quoted = QUOTED.get_or_init(|| {
            Regex::new(r"(?s)<!--.*?-->|```.*?(?:```|\z)|~~~.*?(?:~~~|\z)|`[^`\n]*`").unwrap()
        });
        let prose = quoted.replace_all(&text, " ");
        let matches: Vec<String> = import_re()
            .captures_iter(&prose)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();
        for p in matches {
            let p = paths::expanduser(&p, &paths.home);
            let full = if std::path::Path::new(&p).is_absolute() {
                p
            } else {
                paths::join(&paths::dirname(path), &p)
            };
            n += claude_md_chars(paths, &full, depth + 1);
        }
    }
    n
}

/// What each skill and agent adds to the fixed cost, by kind and name: tokens, sessions and cost.
pub type Lists = BTreeMap<(String, String), (f64, i64, f64)>;

/// What every session pays before you type anything: system prompt, tool definitions, MCP servers, skills,
/// CLAUDE.md... Every agent loads its own, so it is measured for one of them.
pub fn fixed_cost(
    con: &Connection,
    app: &App,
    agent: &str,
    w: &str,
    a: &[SqlArg],
    t: &Obj,
    total: f64,
) -> Result<(Obj, Lists), String> {
    let w = &format!("{w} AND src = '{agent}'");
    let cpt = match agent {
        "claude" => db::chars_per_token(con)?,
        _ => 4.0,
    };
    let term = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let (t_inp, t_cr, t_cw) = (term("inp"), term("cr"), term("cw"));
    // a session that started before the period still has its base in its first reply, not in the
    // smallest one of the period: what is computed per session looks at all of its messages
    let real = "sidechain=0 AND (inp+cw5+cw1h+cr)>0";
    let in_period = format!("{real} AND session IN (SELECT session FROM msgs WHERE {w})");
    let mins_rows = db::q(
        con,
        &format!("SELECT MIN(inp+cw5+cw1h+cr) FROM msgs WHERE {in_period} GROUP BY session"),
        a,
    )?;
    let mut mins: Vec<i64> = mins_rows
        .iter()
        .filter_map(|r| r.values().next().and_then(num_i))
        .collect();
    mins.sort();
    let med = if mins.is_empty() {
        0
    } else {
        mins[mins.len() / 2]
    };
    // the usual size tells a long first message from the base, except for what is known to be loaded
    let known =
        "COALESCE((SELECT system_chars+tools_chars FROM shapes WHERE session=msgs.session),0) \
                 + COALESCE((SELECT SUM(chars) FROM startup WHERE session=msgs.session),0)";
    let base = format!(
        "SELECT session, MIN(MIN(inp+cw5+cw1h+cr), MAX({med}, ({known})/{cpt:?})) base, (SELECT f.model FROM msgs f WHERE f.session = msgs.session AND f.sidechain=0 ORDER BY f.ts LIMIT 1) model FROM msgs WHERE {in_period} GROUP BY session"
    );
    let first = format!(
        "SELECT * FROM (SELECT id, session, day, client, src, model, inp, out, cw5, cw1h, cr, usd, \
         ROW_NUMBER() OVER (PARTITION BY session ORDER BY ts, rowid) n FROM msgs WHERE {in_period}) WHERE n=1"
    );
    // every reply after the first one reads the base from the cache
    let reread = qualify(&t_cr.replace("cr*", "b.base*"), "msgs.model");
    let mut aa: Vec<SqlArg> = a.to_vec();
    aa.extend(a.iter().cloned());
    aa.extend(a.iter().cloned());
    let rereads = db::q(
        con,
        &format!(
            "SELECT msgs.session, SUM({reread}) c, COUNT(*) n FROM msgs \
             JOIN ({base}) b ON b.session=msgs.session \
             JOIN (SELECT id, session FROM ({first})) f ON f.session=msgs.session \
             WHERE msgs.sidechain=0 AND msgs.id<>f.id AND {} GROUP BY msgs.session",
            w.replace("day", "msgs.day")
                .replace("client", "msgs.client")
                .replace("src", "msgs.src")
        ),
        &aa,
    )?;
    // the first reply says how much of the base it wrote to the cache, how much was there already and,
    // with the agents that do not pay for writing it, how much went as plain input
    let written = "MIN(b.base, f.cw5+f.cw1h)";
    let read = format!("MIN(b.base-{written}, f.cr)");
    let parts_of_first = format!(
        "SELECT f.*, {written}*1.0*f.cw5/MAX(f.cw5+f.cw1h,1) w5, \
         {written}*1.0*f.cw1h/MAX(f.cw5+f.cw1h,1) w1, {read} rd, b.base-{written}-{read} plain \
         FROM ({first}) f JOIN ({base}) b ON b.session=f.session"
    );
    let write = format!(
        "{} + {} + {}",
        t_cw.replace("(cw5*", "(w5*").replace("cw1h*", "w1*"),
        t_cr.replace("cr*", "rd*"),
        t_inp.replace("inp*", "plain*")
    );
    let firsts = db::q(
        con,
        &format!("SELECT session, {write} c, 1 n FROM ({parts_of_first}) WHERE {w}"),
        &aa,
    )?;
    let mut costs: HashMap<String, f64> = HashMap::new();
    let (mut spent, mut turns) = (0.0, 0);
    for r in rereads.iter().chain(&firsts) {
        *costs.entry(str_of(r, "session")).or_default() += f_of(r, "c");
        spent += f_of(r, "c");
        turns += i_of(r, "n");
    }
    // never more than what was really paid for the context in the period
    let paid = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({t_inp} + {t_cr} + {t_cw}),0) c FROM msgs WHERE sidechain=0 AND {w}"
        ),
        a,
    )?;
    let cost = spent.min(paid.first().map_or(0.0, |p| f_of(p, "c")));
    let charged = if spent > 0.0 { cost / spent } else { 0.0 };
    let bases: HashMap<String, f64> = db::q(con, &base, a)?
        .iter()
        .map(|r| (str_of(r, "session"), f_of(r, "base")))
        .collect();
    let sessions = bases.len();
    let in_sessions = format!("session IN (SELECT session FROM msgs WHERE {w})");
    let shapes = db::q(
        con,
        &format!("SELECT session, system_chars, parts, deferred FROM shapes WHERE {in_sessions}"),
        a,
    )?;
    let mut loaded: HashMap<String, Vec<Obj>> = HashMap::new();
    for r in db::q(
        con,
        &format!("SELECT session, kind, chars, names FROM startup WHERE {in_sessions}"),
        a,
    )? {
        loaded.entry(str_of(&r, "session")).or_default().push(r);
    }
    let sizes = |r: &Obj, k: &str| -> Vec<(String, f64)> {
        let sizes: Obj = serde_json::from_str(&str_of(r, k)).unwrap_or_default();
        let size = |v: Value| num_f(&v).unwrap_or(0.0);
        sizes.into_iter().map(|(k, v)| (k, size(v))).collect()
    };
    // the sessions that log all they load tell what the others only leave as a remainder
    let is_listed = |s: &&Obj| loaded.contains_key(&str_of(s, "session"));
    let listed = shapes.iter().filter(is_listed).count();
    let told: Vec<&Obj> = shapes
        .iter()
        .filter(|s| listed == 0 || is_listed(s))
        .collect();
    let n = told.len() as f64;
    let mut parts: Vec<(String, f64)> = Vec::new();
    let mut add_part = |k: String, v: f64| match parts.iter_mut().find(|(name, _)| *name == k) {
        Some(e) => e.1 += v,
        None => parts.push((k, v)),
    };
    let mut rest = 0.0;
    let mut lists = Lists::new();
    for s in told {
        let sid = str_of(s, "session");
        let blocks = loaded.get(&sid).map_or(&[][..], Vec::as_slice);
        let mut own = vec![("system".to_string(), f_of(s, "system_chars"))];
        own.extend(sizes(s, "parts"));
        for r in blocks {
            let (kind, chars) = (str_of(r, "kind"), f_of(r, "chars"));
            match kind.as_str() {
                "tool_names" | "mcp_text" => own.extend(sizes(r, "names")),
                "skills" | "agents" | "claude_md" | "project_md" | "rules" | "memory" | "hooks" => {
                    own.push((kind, chars))
                }
                // what Codex adds to its instructions: permissions, environment, app...
                _ => own.push(("system".to_string(), chars)),
            }
        }
        let base = bases.get(&sid).copied().unwrap_or(0.0);
        let known = own.iter().map(|(_, chars)| chars).sum::<f64>() / cpt;
        // sizes in characters are an estimate, the base is what was really sent
        let per_char = if known > base { base / known } else { 1.0 } / cpt;
        for (k, chars) in own {
            add_part(k, chars * per_char / n);
        }
        rest += (base - known).max(0.0) / n;
        let price = costs.get(&sid).copied().unwrap_or(0.0) * charged / base.max(1.0);
        for r in blocks
            .iter()
            .filter(|r| matches!(str_of(r, "kind").as_str(), "skills" | "agents"))
        {
            for (name, chars) in sizes(r, "names") {
                let e = lists.entry((str_of(r, "kind"), name)).or_default();
                let tokens = chars * per_char;
                *e = (e.0 + tokens, e.1 + 1, e.2 + tokens * price);
            }
        }
    }
    if agent == "claude" && n != 0.0 && listed == 0 {
        let g = claude_md_chars(
            &app.paths,
            &paths::join(&app.paths.claude_home, "CLAUDE.md"),
            0,
        ) as f64
            / cpt;
        if g != 0.0 && rest > g {
            add_part("claude_md".to_string(), g);
            rest -= g;
        }
    }
    if rest >= 1.0 {
        add_part(if listed > 0 { "first" } else { "rest" }.to_string(), rest);
    }
    let mut servers: Vec<(String, f64, i64)> = Vec::new(); // name, chars, sessions
    for (k, add) in shapes.iter().flat_map(|s| sizes(s, "parts")) {
        let Some(name) = k.strip_prefix("mcp:") else {
            continue;
        };
        if let Some(e) = servers.iter_mut().find(|(s, _, _)| s == name) {
            e.1 += add;
            e.2 += 1;
        } else {
            servers.push((name.to_string(), add, 1));
        }
    }
    let mut servers_obj = Obj::new();
    for (name, chars, sessions) in &servers {
        servers_obj.insert(
            name.clone(),
            obj! {
                "tokens" => val_i(round_int(chars / cpt / *sessions as f64)),
                "sessions" => val_i(*sessions),
            },
        );
    }
    // many servers that weigh next to nothing would bury the rest
    let small = 0.02 * parts.iter().map(|(_, v)| v).sum::<f64>();
    let is_small = |(k, v): &(String, f64)| k.starts_with("mcp:") && *v < small;
    if parts.iter().filter(|p| is_small(p)).count() > 1 {
        let (few, mut kept): (Vec<_>, Vec<_>) = parts.into_iter().partition(is_small);
        kept.push(("mcp_rest".to_string(), few.iter().map(|(_, v)| v).sum()));
        parts = kept;
    }
    let mut parts_sorted: Vec<(String, f64)> = parts;
    // Python sorts by -round(v) with a stable sort: when two parts round to the same token count,
    // they keep their insertion order even if their raw decimals differ.
    parts_sorted.sort_by_key(|x| std::cmp::Reverse(round_int(x.1)));
    let parts_out: Vec<Value> = parts_sorted
        .iter()
        .map(|(k, v)| obj! {"k" => val_s(k), "tokens" => val_i(round_int(*v))})
        .collect();
    let measured = shapes.len() as f64;
    let deferred_sum: f64 = shapes.iter().map(|s| f_of(s, "deferred")).sum();
    let deferred = if measured != 0.0 {
        round_int(deferred_sum / measured)
    } else {
        0
    };
    let share = if total != 0.0 {
        100.0 * cost / total
    } else {
        0.0
    };
    let fixed = match obj! {
        "agent" => val_s(agent),
        "sessions" => val_i(sessions as i64),
        "base" => val_i(round_int(bases.values().sum::<f64>() / sessions.max(1) as f64)),
        "turns" => val_i(turns),
        "cost" => val_f(cost),
        "share" => val_f(share),
        "measured" => val_i(shapes.len() as i64),
        "listed" => val_i(listed as i64),
        "deferred" => val_i(deferred),
        "parts" => Value::Array(parts_out),
        "servers" => Value::Object(servers_obj),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Ok((fixed, lists))
}

// ---------------------------------------------------------------- read_config

fn glob_mtime_sorted(pattern_dir: &str) -> Vec<(String, std::time::SystemTime)> {
    let mut out: Vec<(String, std::time::SystemTime)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(pattern_dir) {
        for e in rd.flatten() {
            if let Ok(md) = e.metadata() {
                if let Ok(mt) = md.modified() {
                    out.push((e.path().to_string_lossy().into_owned(), mt));
                }
            }
        }
    }
    out.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn plugin_versions(app: &App, name: &str, mkt: &str) -> Vec<String> {
    let mut dir = paths::join(&app.paths.claude_home, "plugins");
    dir = paths::join(&dir, "cache");
    dir = paths::join(&dir, mkt);
    dir = paths::join(&dir, name);
    glob_mtime_sorted(&dir)
        .into_iter()
        .map(|(p, _)| p)
        // a version that was replaced stays on disk for a while, marked
        .filter(|p| paths::is_dir(p) && !paths::exists(&paths::join(p, ".orphaned_at")))
        .collect()
}

/// Names of the agents in ~/.claude/agents and its subfolders. The ones of a project are not there: they
/// are not the user's to take out.
pub fn own_agents(app: &App) -> HashSet<String> {
    let name_re = Regex::new(r#"(?m)^name:\s*["']?([^"'\s]+)"#).unwrap();
    let mut files = Vec::new();
    walk_files(
        &paths::join(&app.paths.claude_home, "agents"),
        ".md",
        &mut files,
    );
    files
        .iter()
        .filter_map(|file| read_head(std::path::Path::new(file), -1).ok())
        .filter_map(|text| Some(name_re.captures(&front_matter(text))?[1].to_string()))
        .collect()
}

/// Enabled plugins with nothing that works without leaving a name behind, as a hook does: when no skill,
/// agent or MCP server of theirs is used, they are not used at all. Name -> folder.
pub fn plain_plugins(app: &App) -> HashMap<String, String> {
    const UNSEEN: [&str; 12] = [
        "hooks",
        ".lsp.json",
        "lspServers",
        "output-styles",
        "outputStyles",
        "monitors",
        "themes",
        "experimental",
        "workflows",
        "channels",
        "bin",
        "settings.json",
    ];
    let settings = crate::settings::read_settings(&app.paths.settings).unwrap_or_default();
    let enabled = settings.get("enabledPlugins").and_then(Value::as_object);
    enabled
        .into_iter()
        .flatten()
        .filter(|(_, on)| py_truthy(on))
        .filter_map(|(key, _)| key.split_once('@'))
        .filter_map(|(name, mkt)| Some((name.to_string(), plugin_versions(app, name, mkt).pop()?)))
        .filter(|(_, dir)| {
            let dir = std::path::Path::new(dir);
            let manifest = small_json(&dir.join(".claude-plugin").join("plugin.json"));
            !UNSEEN
                .iter()
                .any(|x| dir.join(x).exists() || manifest.contains_key(*x))
        })
        .collect()
}

/// Only the keys that affect cost; the whole settings.json is never returned.
/// What sits between the opening `---` and the next one: nothing else in an agent file sets its model.
fn front_matter(text: String) -> String {
    let Some(body) = text.strip_prefix("---") else {
        return String::new();
    };
    let end = body.find("\n---").unwrap_or(body.len());
    format!("---{}", &body[..end])
}

pub fn read_config(app: &App) -> Obj {
    let mut cfg = Obj::new();
    cfg.insert("autoCompactWindow".to_string(), Value::Null);
    cfg.insert("bashOutputMaxChars".to_string(), Value::Null);
    cfg.insert("subagent_model".to_string(), Value::Null);
    cfg.insert("effort".to_string(), Value::Null);
    cfg.insert("opus_plugin_agents".to_string(), Value::Array(Vec::new()));
    cfg.insert("read_rule".to_string(), Value::Bool(false));
    cfg.insert("read_guard".to_string(), Value::Bool(false));
    cfg.insert("gap_hook".to_string(), Value::Bool(false));
    cfg.insert("statusline".to_string(), Value::Bool(false));
    cfg.insert("caveman".to_string(), Value::Bool(false));
    cfg.insert("cbm".to_string(), Value::Bool(false));
    let st = crate::settings::read_settings(&app.paths.settings).unwrap_or_else(|_| {
        cfg.insert("unreadable".to_string(), Value::Bool(true));
        Obj::new()
    });
    cfg.insert(
        "autoCompactWindow".to_string(),
        st.get("autoCompactWindow")
            .and_then(token_count)
            .map(val_i)
            .unwrap_or(Value::Null),
    );
    cfg.insert(
        "promptCacheTtl".to_string(),
        st.get("promptCacheTtl").cloned().unwrap_or(Value::Null),
    );
    let hooks: Obj = match st.get("hooks") {
        Some(Value::Object(m)) => m.clone(),
        _ => Obj::new(),
    };
    let mut hook_sets: Vec<Obj> = vec![hooks];
    let enabled: Vec<(String, Value)> = match st.get("enabledPlugins") {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => Vec::new(),
    };
    for (key, on) in &enabled {
        if py_truthy(on) && key.contains('@') {
            let (name, mkt) = key.split_once('@').unwrap();
            let vers = plugin_versions(app, name, mkt);
            if let Some(last) = vers.last() {
                if let Ok(Value::Object(val)) = read_json(std::path::Path::new(&paths::join(
                    &paths::join(last, "hooks"),
                    "hooks.json",
                ))) {
                    if let Some(Value::Object(h)) = val.get("hooks") {
                        hook_sets.push(h.clone());
                    } else {
                        hook_sets.push(Obj::new());
                    }
                }
            }
        }
    }
    // any other hook on the same event does something else: ours is told apart by its script name
    let ours = |entry: &Value, names: &[&str]| -> bool {
        entry
            .get("hooks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("command").map(py_str_value))
            .any(|c| {
                let c = c.to_lowercase().replace('_', "-");
                names.iter().any(|n| c.contains(n))
            })
    };
    let entries = |event: &str| -> Vec<Value> {
        hook_sets
            .iter()
            .filter_map(|h| h.get(event).and_then(Value::as_array))
            .flatten()
            .cloned()
            .collect()
    };
    let read_guard = entries("PreToolUse").iter().any(|m| {
        let matcher = m.get("matcher").map(py_str_value).unwrap_or_default();
        matcher.contains("Read") && ours(m, &["tokenometro", "read-guard"])
    });
    cfg.insert("read_guard".to_string(), Value::Bool(read_guard));
    let gap_hook = entries("UserPromptSubmit")
        .iter()
        .any(|m| ours(m, &["tokenometro", "cache-gap"]));
    cfg.insert("gap_hook".to_string(), Value::Bool(gap_hook));
    cfg.insert(
        "statusline".to_string(),
        Value::Bool(
            st.get("statusLine")
                .filter(|v| py_truthy(v))
                .is_some_and(|v| {
                    let command = v.get("command").and_then(Value::as_str).unwrap_or("");
                    !command.contains("tokenometro") || command.contains("--tee")
                }),
        ),
    );
    // with every hook switched off, none of them is running, and neither is the statusLine
    if st.get("disableAllHooks").map(py_truthy).unwrap_or(false) {
        for k in ["read_guard", "gap_hook", "statusline"] {
            cfg.insert(k.to_string(), Value::Bool(false));
        }
    }
    let ctx_re = Regex::new(r"(?i)context[-_]?meter|status[-_]?line|ctx[-_]?bar").unwrap();
    let ctx_plugins: Vec<Value> = enabled
        .iter()
        .filter(|(k, on)| {
            py_truthy(on) && {
                let name = k.split('@').next().unwrap_or("");
                ctx_re.is_match(name)
            }
        })
        .map(|(k, _)| val_s(k.split('@').next().unwrap_or("")))
        .collect();
    cfg.insert("ctx_plugins".to_string(), Value::Array(ctx_plugins));
    cfg.insert(
        "caveman".to_string(),
        Value::Bool(paths::is_dir(&paths::join(
            &app.paths.claude_home,
            "skills/caveman",
        ))),
    );
    cfg.insert(
        "cbm".to_string(),
        Value::Bool(
            [
                ".local/bin/codebase-memory-mcp",
                ".local/bin/codebase-memory-mcp.exe",
                "AppData/Local/Programs/codebase-memory-mcp/codebase-memory-mcp.exe",
            ]
            .iter()
            .any(|p| paths::exists(&paths::join(&app.paths.home, p))),
        ),
    );
    cfg.insert(
        "bashOutputMaxChars".to_string(),
        st.get("bashOutputMaxChars").cloned().unwrap_or(Value::Null),
    );
    let subagent_model = match st.get("env") {
        Some(Value::Object(env)) => env
            .get("CLAUDE_CODE_SUBAGENT_MODEL")
            .cloned()
            // "inherit" is the same as not setting it
            .filter(|v| v.as_str() != Some("inherit"))
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    cfg.insert("subagent_model".to_string(), subagent_model);
    let forced = st
        .get("env")
        .and_then(|e| e.get("CLAUDE_CODE_SUBAGENT_MODEL_FORCE"))
        .is_some_and(|v| py_truthy(v) && !matches!(py_str_value(v).as_str(), "0" | "false"));
    cfg.insert("subagent_force".to_string(), Value::Bool(forced));
    // the environment variable and the per-model setting win over autoCompactWindow
    let by_env = st
        .get("env")
        .and_then(|e| e.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"))
        .filter(|v| py_truthy(v))
        .and_then(|v| py_str_value(v).trim().parse::<i64>().ok())
        .map(val_i);
    let by_model = st
        .get("modelSettings")
        .and_then(|v| v.as_object())
        .and_then(|m| {
            m.values()
                .filter_map(|x| x.get("autoCompactWindow"))
                .find(|v| py_truthy(v))
        })
        .cloned();
    if let Some(limit) = by_env.or(by_model) {
        cfg.insert("autoCompactWindow".to_string(), limit);
        cfg.insert("acw_override".to_string(), Value::Bool(true));
    }
    let effort = {
        let ms = st
            .get("modelSettings")
            .filter(|v| py_truthy(v))
            .and_then(|v| v.as_object());
        let op = ms
            .and_then(|m| m.get("claude-opus-5-5"))
            .filter(|v| py_truthy(v))
            .and_then(|v| v.as_object());
        let e = op
            .and_then(|m| m.get("effortLevel"))
            .cloned()
            .unwrap_or(Value::Null);
        if py_truthy(&e) {
            e
        } else {
            st.get("effortLevel").cloned().unwrap_or(Value::Null)
        }
    };
    cfg.insert("effort".to_string(), effort);
    let mut opus_agents: Vec<Value> = Vec::new();
    let head_re = Regex::new(r"(?m)^model:\s*(\S+)").unwrap();
    for (key, on) in &enabled {
        if !py_truthy(on) || !key.contains('@') {
            continue;
        }
        let (name, mkt) = key.split_once('@').unwrap();
        let vers = plugin_versions(app, name, mkt);
        let some_vers = vers.last();
        if let Some(last) = some_vers {
            let agents_dir = paths::join(last, "agents");
            if let Ok(rd) = std::fs::read_dir(&agents_dir) {
                for e in rd.flatten() {
                    let f = e.path().to_string_lossy().into_owned();
                    if !f.ends_with(".md") {
                        continue;
                    }
                    let head = match read_head(std::path::Path::new(&f), -1).map(front_matter) {
                        Ok(h) => h,
                        Err(_) => continue,
                    };
                    let base_name = paths::basename(&f);
                    let base = base_name
                        .strip_suffix(".md")
                        .unwrap_or(&base_name)
                        .to_string();
                    let has_sonnet = paths::exists(&paths::join(
                        &paths::join(&app.paths.claude_home, "agents"),
                        &format!("{}-sonnet.md", base),
                    ));
                    if let Some(caps) = head_re.captures(&head) {
                        let model = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                        if model.contains("opus") && !has_sonnet {
                            opus_agents.push(val_s(&format!("{}:{}", name, base)));
                        }
                    }
                }
            }
        }
    }
    cfg.insert("opus_plugin_agents".to_string(), Value::Array(opus_agents));
    // every agent that names its own model, and which of them name Opus
    let mut own = Vec::new();
    let mut own_opus = Vec::new();
    let mut folders = vec![(String::new(), paths::join(&app.paths.claude_home, "agents"))];
    for (key, on) in &enabled {
        if let (true, Some((name, mkt))) = (py_truthy(on), key.split_once('@')) {
            if let Some(last) = plugin_versions(app, name, mkt).last() {
                folders.push((format!("{name}:"), paths::join(last, "agents")));
            }
        }
    }
    for (prefix, dir) in folders {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let file = e.path();
            if file.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Ok(head) = read_head(&file, -1).map(front_matter) else {
                continue;
            };
            let Some(model) = head_re.captures(&head).map(|c| c[1].to_string()) else {
                continue;
            };
            if model == "inherit" {
                continue;
            }
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let agent = format!("{prefix}{stem}");
            if model.contains("opus") {
                own_opus.push(val_s(&agent));
            }
            own.push(val_s(&agent));
        }
    }
    cfg.insert("own_model_agents".to_string(), Value::Array(own));
    cfg.insert("own_opus_agents".to_string(), Value::Array(own_opus));
    let read_rule = match read_head(
        std::path::Path::new(&paths::join(&app.paths.claude_home, "CLAUDE.md")),
        -1,
    ) {
        // the two words of a read-by-ranges rule, near each other
        Ok(text) => Regex::new(r"(?is)\boffset\b.{0,120}\blimit\b|\blimit\b.{0,120}\boffset\b")
            .unwrap()
            .is_match(&text),
        Err(_) => false,
    };
    cfg.insert("read_rule".to_string(), Value::Bool(read_rule));
    cfg
}

// ---------------------------------------------------------------- session_detail

pub fn session_detail(app: &App, sid: &str) -> Result<Obj, String> {
    let con = db::connect(app)?;
    let prices = load_prices(&app.paths);
    let c_expr = cost_expr_for(&prices, &db::models(&con)?);
    let terms = cost_terms_for(&prices, &db::models(&con)?);
    let t = Value::Object({
        let mut m = Obj::new();
        for (k, v) in terms {
            m.insert(k, val_s(&v));
        }
        m
    });
    let t_out = t.get("out").and_then(|v| v.as_str()).unwrap_or("");
    let _t_cr = t.get("cr").and_then(|v| v.as_str()).unwrap_or("");
    let _t_cw = t.get("cw").and_then(|v| v.as_str()).unwrap_or("");
    let _t_inp = t.get("inp").and_then(|v| v.as_str()).unwrap_or("");
    let _t_think = t_out.replace("out*", "think*");
    let ctx_expr = "(inp+cw5+cw1h+cr)";
    let mut r = Obj::new();
    r.insert("session".to_string(), val_s(sid));
    let by_model = db::q(
        &con,
        &format!("SELECT model, sidechain, COUNT(*) turns, SUM({}) cost FROM msgs WHERE session=? GROUP BY model, sidechain ORDER BY cost DESC", c_expr),
        &[s(sid)],
    )?;
    r.insert(
        "by_model".to_string(),
        Value::Array(by_model.into_iter().map(Value::Object).collect()),
    );
    let tools = db::q(
        &con,
        "SELECT name, COUNT(*) calls, SUM(result_chars) chars, SUM(is_error) errors FROM tools WHERE session=? GROUP BY name ORDER BY chars DESC LIMIT 8",
        &[s(sid)],
    )?;
    r.insert(
        "tools".to_string(),
        Value::Array(tools.into_iter().map(Value::Object).collect()),
    );
    let totals = db::q(
        &con,
        "SELECT (SELECT COUNT(DISTINCT name) FROM tools WHERE session=?1) tools_total, (SELECT COUNT(DISTINCT agent) FROM msgs WHERE session=?1 AND sidechain=1) agents_total",
        &[s(sid)],
    )?;
    r.extend(totals.into_iter().flatten());
    let big_calls = db::q(
        &con,
        "SELECT name, input_head, result_chars, sidechain FROM tools WHERE session=? ORDER BY result_chars DESC LIMIT 8",
        &[s(sid)],
    )?;
    r.insert(
        "big_calls".to_string(),
        Value::Array(big_calls.into_iter().map(Value::Object).collect()),
    );
    let ag_rows = db::q(
        &con,
        &format!(
            "SELECT agent, GROUP_CONCAT(DISTINCT model) models, COUNT(*) turns, SUM({}) cost FROM msgs WHERE session=? AND sidechain=1 AND agent IS NOT NULL GROUP BY agent ORDER BY cost DESC LIMIT 10",
            c_expr
        ),
        &[s(sid)],
    )?;
    let mut ag: Vec<Value> = Vec::new();
    for mut x in ag_rows {
        let meta = known_agent_meta(&con, &app.paths, Some(&val_s(sid)), x.get("agent"));
        let typ = meta.get("agentType").cloned().unwrap_or(Value::Null);
        let desc = meta.get("description").cloned().unwrap_or(Value::Null);
        x.insert("type".to_string(), typ);
        x.insert("description".to_string(), desc);
        ag.push(Value::Object(x));
    }
    r.insert("agents".to_string(), Value::Array(ag));
    let rows = db::q(
        &con,
        &format!(
            "SELECT ts, sidechain, {} , {} FROM msgs WHERE session=? ORDER BY ts",
            ctx_expr, c_expr
        ),
        &[s(sid)],
    )?;
    let compacted: Vec<String> = db::q(
        &con,
        "SELECT ts FROM compacts WHERE session=? AND sidechain=0 AND ts IS NOT NULL",
        &[s(sid)],
    )?
    .iter()
    .map(|r| str_of(r, "ts"))
    .collect();
    let mut last_main = String::new();
    let mut segs: Vec<Obj> = Vec::new();
    let mut cur: Option<usize> = None;
    let mut prev: Option<f64> = None;
    for row in &rows {
        let vals: Vec<Value> = row.values().cloned().collect();
        let ts = vals.first().cloned().unwrap_or(Value::Null);
        let side = vals.get(1).and_then(num_i).unwrap_or(0) != 0;
        let cx = vals.get(2).and_then(num_f).unwrap_or(0.0);
        let co = vals.get(3).and_then(num_f);
        let at = ts.as_str().unwrap_or("");
        let summarised = !side
            && prev.is_some()
            && compacted
                .iter()
                .any(|c| c.as_str() > last_main.as_str() && c.as_str() <= at);
        if !side {
            last_main = at.to_string();
        }
        // the drop in context is the only clue in transcripts read before the time was stored
        let new_seg = cur.is_none()
            || summarised
            || (!side && prev.is_some() && cx < prev.unwrap() * 0.5 && prev.unwrap() > 100000.0);
        if new_seg {
            segs.push(
                match obj! {
                    "from" => ts.clone(),
                    "turns" => val_i(0),
                    "cost" => val_f(0.0),
                    "peak" => val_i(0),
                } {
                    Value::Object(m) => m,
                    _ => Obj::new(),
                },
            );
            cur = Some(segs.len() - 1);
        }
        let seg = &mut segs[cur.unwrap()];
        let turns = i_of(seg, "turns");
        seg.insert("turns".to_string(), val_i(turns + 1));
        let cost = f_of(seg, "cost") + co.unwrap_or(0.0);
        seg.insert("cost".to_string(), val_f(cost));
        if !side {
            let peak = f_of(seg, "peak");
            if cx > peak {
                seg.insert(
                    "peak".to_string(),
                    if cx.fract() == 0.0 {
                        val_i(cx as i64)
                    } else {
                        val_f(cx)
                    },
                );
            }
            prev = Some(cx);
        }
    }
    r.insert(
        "segments".to_string(),
        Value::Array(segs.into_iter().map(Value::Object).collect()),
    );
    Ok(r)
}

// ---------------------------------------------------------------- model_fit

fn price_of_word(prices: &Obj, word: &str) -> Option<Obj> {
    let mut keys: Vec<&String> = prices
        .keys()
        .filter(|k| !k.starts_with('_') && k.contains(word))
        .collect();
    keys.sort();
    // with the fields the user left out filled in, as everywhere else
    keys.last().map(|k| price_of(prices).get(k).clone())
}

fn doc_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(md|markdown|txt|json|ya?ml|csv|toml|ini)\s*$").unwrap())
}

pub fn model_fit(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    c_expr: &str,
    prices: &Obj,
) -> Result<Obj, String> {
    let son = price_of_word(prices, "sonnet");
    let hai = price_of_word(prices, "haiku");
    let mut out = Obj::new();
    out.insert("by_session".to_string(), Value::Object(Obj::new()));
    out.insert("rec".to_string(), Value::Null);
    let Some(son) = son else { return Ok(out) };
    let rows = db::q(
        con,
        &format!(
            "SELECT session, SUM({}) cost, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN {} ELSE 0 END) opus_cost, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN inp ELSE 0 END) inp, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN out ELSE 0 END) out, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN cr ELSE 0 END) cr, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN cw5 ELSE 0 END) cw5, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN cw1h ELSE 0 END) cw1h FROM msgs WHERE {} GROUP BY session",
            c_expr, c_expr, w
        ),
        a,
    )?;
    let of_period = format!("session IN (SELECT session FROM msgs WHERE {w})");
    let whole: std::collections::HashMap<String, (f64, f64)> = db::q(
        con,
        &format!(
            "SELECT session, SUM(CASE WHEN sidechain=0 THEN 1 ELSE 0 END) turns, SUM(CASE WHEN model LIKE '%opus%' AND sidechain=0 THEN {c_expr} ELSE 0 END) opus_cost FROM msgs WHERE {of_period} GROUP BY session"
        ),
        a,
    )?
    .iter()
    .map(|r| (str_of(r, "session"), (f_of(r, "turns"), f_of(r, "opus_cost"))))
    .collect();
    let edit_tools = ["Edit", "Write", "MultiEdit", "NotebookEdit"];
    let ph = vec!["?"; edit_tools.len()].join(",");
    let mut ta: Vec<SqlArg> = a.to_vec();
    for et in edit_tools {
        ta.push(s(et));
    }
    let tl_rows = db::q(
        con,
        &format!("SELECT session, name, COALESCE(file, input_head) input_head, is_error FROM tools WHERE {} AND (name IN ({}) OR name IN ('Bash','PowerShell'))", of_period, ph),
        &ta,
    )?;
    let mut tl: Vec<(String, Obj)> = Vec::new();
    let mut files: HashSet<(String, String)> = HashSet::new();
    for r in &tl_rows {
        let sid = str_of(r, "session");
        let idx = match tl.iter().position(|(s, _)| *s == sid) {
            Some(i) => i,
            None => {
                tl.push((
                    sid.clone(),
                    obj! {"edits" => val_i(0), "errs" => val_i(0), "docs" => val_i(0)}
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ));
                tl.len() - 1
            }
        };
        let t = &mut tl[idx].1;
        let name = str_of(r, "name");
        if name == "Bash" || name == "PowerShell" {
            t.insert(
                "errs".to_string(),
                val_i(i_of(t, "errs") + r.get("is_error").and_then(num_i).unwrap_or(0)),
            );
        } else if !files.insert((sid.clone(), str_of(r, "input_head"))) {
            // files are counted, not the calls that touched them
        } else if doc_ext_re().is_match(&str_of(r, "input_head")) {
            t.insert("docs".to_string(), val_i(i_of(t, "docs") + 1));
        } else {
            t.insert("edits".to_string(), val_i(i_of(t, "edits") + 1));
        }
    }
    let reprice = |p: &Obj, r: &Obj| -> f64 {
        (f_of(r, "inp") * f_of(p, "input")
            + f_of(r, "out") * f_of(p, "output")
            + f_of(r, "cr") * f_of(p, "cache_read")
            + f_of(r, "cw5") * f_of(p, "cache_write_5m")
            + f_of(r, "cw1h") * f_of(p, "cache_write_1h"))
            / 1e6
    };
    let keys = ["sonnet", "opusplan", "haiku", "opus"];
    let mut counts = [0i64; 4];
    let mut sums = [0.0f64; 4];
    let mut by_session = Obj::new();
    for r in &rows {
        let opus_cost = f_of(r, "opus_cost");
        if opus_cost == 0.0 {
            continue;
        }
        let sid = str_of(r, "session");
        let t = tl.iter().find(|(s, _)| *s == sid).map(|(_, t)| t.clone());
        let ed = t.as_ref().map(|t| i_of(t, "edits")).unwrap_or(0);
        let er = t.as_ref().map(|t| i_of(t, "errs")).unwrap_or(0);
        let docs = t.as_ref().map(|t| i_of(t, "docs")).unwrap_or(0);
        let s_save = opus_cost - reprice(&son, r);
        let (turns, all_opus) = whole.get(&sid).copied().unwrap_or_default();
        let (m, save, why): (&str, f64, String) = if ed == 0
            && turns <= 10.0
            && all_opus < 2.0
            && hai.is_some()
        {
            (
                "haiku",
                if let Some(h) = &hai {
                    opus_cost - reprice(h, r)
                } else {
                    0.0
                },
                ctx.tr(
                    app,
                    "short session, no files touched",
                    "sesión corta sin tocar ficheros",
                )
                .to_string(),
            )
        } else if ed == 0 {
            let first = if docs != 0 {
                ctx.tr(
                    app,
                    "only edited docs or config",
                    "solo editó documentación o configuración",
                )
            } else {
                ctx.tr(app, "edited no files", "no editó ningún fichero")
            };
            let second = ctx.tr(
                app,
                ": read, search, review or document",
                ": leer, buscar, revisar o documentar",
            );
            ("sonnet", s_save, format!("{}{}", first, second))
        } else if ed < 10 && er < 5 {
            (
                "opusplan",
                s_save / 2.0,
                ctx.trf(app,
                    format!("{} code edit(s) and {} error(s): Opus plans and Sonnet executes (saving estimated at half)", ed, er),
                    format!("{} edición(es) de código y {} error(es): Opus planifica y Sonnet ejecuta (ahorro estimado a la mitad)", ed, er)),
            )
        } else {
            (
                "opus",
                0.0,
                ctx.trf(
                    app,
                    format!(
                        "{} code edits and {} Bash errors: long work or debugging",
                        ed, er
                    ),
                    format!(
                        "{} ediciones de código y {} errores de Bash: trabajo largo o depuración",
                        ed, er
                    ),
                ),
            )
        };
        by_session.insert(
            sid,
            obj! {
                "model" => val_s(m),
                "save" => val_f(round_n(save, 2)),
                "why" => val_s(&why),
                "edits" => val_i(ed),
                "errs" => val_i(er),
            },
        );
        let idx = keys.iter().position(|k| *k == m).unwrap_or(3);
        counts[idx] += 1;
        sums[idx] += save;
    }
    let saving = sums[0] + sums[1] + sums[2];
    if saving >= 5.0 {
        let t_vals: [(&str, i64, f64); 4] = [
            ("sonnet", counts[0], sums[0]),
            ("opusplan", counts[1], sums[1]),
            ("haiku", counts[2], sums[2]),
            ("opus", counts[3], sums[3]),
        ];
        let parts: Vec<String> = t_vals
            .iter()
            .filter(|(k, n, _)| *n != 0 && *k != "opus")
            .map(|(k, n, v)| {
                format!(
                    "{} {} {} (~{})",
                    n,
                    ctx.tr(app, "with", "con"),
                    k,
                    ctx.money(app, *v, 0)
                )
            })
            .collect();
        let sym = ctx.sym(app);
        let joined = parts.join(", ");
        let ev = ctx.trf(app,
            format!("Judging by what each Opus session actually did (files edited, errors), these would have been enough: {}. {} did need Opus. See the «Cost-effective model» column in «Costliest sessions».", joined, counts[3]),
            format!("Según lo que hizo cada sesión con Opus (ficheros editados, errores), habrían bastado: {}. {} sí necesitaban Opus. Columna «Modelo rentable» de «Sesiones más caras».", joined, counts[3]));
        let rec = match obj! {
            "id" => val_s("model-fit"),
            "title" => val_s(ctx.tr(app, "Use a smaller model when the task allows it", "Usa un modelo menor cuando la tarea lo permita")),
            "status" => val_s("todo"),
            "impact" => val_f(saving),
            "impact_note" => val_s(ctx.tr(app, "upper bound: same tokens at the smaller model's price; a smaller model may need more turns", "techo: mismos tokens con el precio del modelo menor; un modelo menor puede necesitar más turnos")),
            "confidence" => val_s(ctx.tr(app, "medium (the rule looks at what the session did, not how hard it was)", "media (la regla mira lo que hizo la sesión, no lo difícil que era)")),
            "evidence" => val_s(&ev),
            "action" => val_s(ctx.tr(app, "At the start: /model sonnet to review, research, document or take notes; /model opusplan for bounded changes; Opus only for debugging and big changes. Choose at the start or right after /clear: switching later rewrites the cache.", "Al empezar: /model sonnet para revisar, investigar, documentar o notas; /model opusplan para cambios acotados; Opus solo para depuración y cambios grandes. Elige al empezar o justo tras /clear: cambiar más tarde reescribe la caché.")),
            "verify" => val_s(ctx.tr(app, "This card's saving drops week by week and Sonnet's cost grows in «By model».", "El ahorro de esta tarjeta baja semana a semana y crece el coste de Sonnet en «Por modelo».")),
            "tradeoff" => val_s(ctx.tr(app, "Sonnet gets hard code right less often: if you have to redo it, the saving is lost.", "Sonnet acierta menos en código difícil: si toca repetir, el ahorro se pierde.")),
            "metric" => val_f(round_n(saving, 1)),
            "metric_label" => val_s(&ctx.trf(app, format!("{} that could have run on a smaller model", sym), format!("{} que podían ir con un modelo menor", sym))),
            "metric_money" => Value::Bool(true),
            "tools" => Value::Array(vec![obj! {
                "n" => val_s("/model"),
                "k" => val_s(ctx.tr(app, "command", "comando")),
                "why" => val_s(ctx.tr(app, "switches the model of the running session", "cambia el modelo de la sesión en curso")),
                "cost" => val_s(ctx.tr(app, "free", "gratis")),
            }]),
            "prompt" => val_s(ctx.tr(app, "Look at what this task involves and tell me in one line whether Sonnet is enough, whether opusplan is better, or whether it needs Opus, with the reason. If a smaller one is enough, remind me of the /model command to switch.", "Mira en qué consiste esta tarea y dime en una línea si basta con Sonnet, si conviene opusplan o si necesita Opus, con el motivo. Si basta uno menor, recuérdame el comando /model para cambiarlo.")),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        };
        out.insert("rec".to_string(), Value::Object(rec));
    }
    out.insert("by_session".to_string(), Value::Object(by_session));
    Ok(out)
}

// ---------------------------------------------------------------- plan_info

fn iso_off(dt: &DateTime<FixedOffset>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// The windows of Codex can have any length, so their kind says it: `codex:<minutes>`.
pub(crate) fn span_for(kind: &str) -> Duration {
    match kind.strip_prefix("codex:").and_then(|m| m.parse().ok()) {
        Some(minutes) => Duration::minutes(minutes),
        None if kind == "five_hour" => Duration::hours(5),
        None => Duration::days(7),
    }
}

pub(crate) fn agent_of_window(kind: &str) -> &'static str {
    if kind.starts_with("codex:") {
        "codex"
    } else {
        "claude"
    }
}

fn utc_to_off(dt: DateTime<Utc>) -> DateTime<FixedOffset> {
    dt.fixed_offset()
}

fn rolling(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    c_expr: &str,
    tot: &str,
    live: &mut [Value],
    kind: &str,
    now: DateTime<Utc>,
) -> Result<Obj, String> {
    let sp = span_for(kind);
    let src = agent_of_window(kind);
    let since = iso_off(&utc_to_off(now - sp));
    let r = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({}),0) c, COALESCE(SUM({}),0) t FROM msgs WHERE ts >= ? AND src='{}'",
            c_expr, tot, src
        ),
        &[s(&since)],
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    for x in live.iter_mut().filter(|x| x["src"] == src) {
        let sid = x.get("session").cloned().unwrap_or(Value::Null);
        let sc = db::q(
            con,
            &format!(
                "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE session=? AND ts >= ? AND src='{}'",
                c_expr, src
            ),
            &[db::from_json(&sid), s(&since)],
        )?
        .into_iter()
        .next()
        .and_then(|r| r.get("c").cloned())
        .unwrap_or(val_i(0));
        if let Value::Object(m) = x {
            if !matches!(m.get("plan"), Some(Value::Object(_))) {
                m.insert("plan".to_string(), Value::Object(Obj::new()));
            }
            if let Some(Value::Object(plan)) = m.get_mut("plan") {
                plan.insert(kind.to_string(), obj! {"cost" => sc, "pct" => Value::Null});
            }
        }
    }
    let mut out = Obj::new();
    out.insert("kind".to_string(), val_s(kind));
    out.insert("pct".to_string(), Value::Null);
    out.insert("cost".to_string(), r.get("c").cloned().unwrap_or(val_i(0)));
    out.insert(
        "tokens".to_string(),
        r.get("t").cloned().unwrap_or(val_i(0)),
    );
    let usual = limits::usual(con, c_expr, kind, now)?;
    out.insert(
        "limit_cost".to_string(),
        usual.map_or(Value::Null, |x| val_f(x.0)),
    );
    out.insert(
        "limit_n".to_string(),
        val_i(usual.map_or(0, |x| x.1 as i64)),
    );
    let _ = (ctx, app);
    Ok(out)
}

/// One window of a plan as of its last reading (`pct` at `at`), what was spent in it and the estimated cap.
fn window(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    c_expr: &str,
    tot: &str,
    live: &mut [Value],
    kind: &str,
    pct: f64,
    at: DateTime<FixedOffset>,
    reset: DateTime<FixedOffset>,
    now: DateTime<Utc>,
) -> Result<Obj, String> {
    let sp = span_for(kind);
    let src = agent_of_window(kind);
    let start = reset - sp;
    let at_iso = iso_off(&at);
    let at_cost_row = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE ts >= ? AND ts <= ? AND src='{}'",
            c_expr, src
        ),
        &[s(&iso_off(&start)), s(&format!("{}Z", at_iso))],
    )?;
    let at_cost = at_cost_row
        .first()
        .and_then(|r| r.get("c"))
        .cloned()
        .unwrap_or(val_i(0));
    let _ = db::exec(
        con,
        "INSERT OR IGNORE INTO plan_hist(at, kind, pct, cost, start) VALUES(?,?,?,?,?)",
        &[
            s(&at_iso),
            s(kind),
            f(pct),
            db::from_json(&at_cost),
            s(&iso_off(&start)),
        ],
    );
    if reset.with_timezone(&Utc) <= now {
        // the reading belongs to a window that already reset
        return rolling(con, ctx, app, c_expr, tot, live, kind, now);
    }
    let now_ = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({}),0) c, COALESCE(SUM({}),0) t FROM msgs WHERE ts >= ? AND ts < ? AND src='{}'",
            c_expr, tot, src
        ),
        &[s(&iso_off(&start)), s(&iso_off(&reset))],
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let cap_args = vec![s(kind), s(&iso_off(&utc_to_off(now - Duration::days(30))))];
    // Codex leaves a reading with every reply: of each % only the first, as more spent at the same % would raise the cap.
    // And every new try with the plan used up is refused too: of those, the first of each window
    let own = if src == "codex" {
        "pct, substr(start, 1, 13)"
    } else {
        "start, CASE WHEN cost IS NOT NULL THEN at END"
    };
    let hist = format!(
        "(SELECT MIN(at) at, kind, pct, cost, start FROM plan_hist WHERE kind=?1 AND at >= ?2 GROUP BY {own})"
    );
    let cap_rows = db::q(
        con,
        &format!(
            "WITH m AS MATERIALIZED (SELECT ts, {c_expr} c FROM msgs WHERE src='{src}' AND ts >= (SELECT MIN(start) FROM plan_hist WHERE kind=?1 AND at >= ?2)) SELECT CASE WHEN h.start IS NULL THEN h.cost ELSE (SELECT COALESCE(SUM(c),0) FROM m WHERE ts >= h.start AND ts <= h.at || 'Z') END cost, h.pct pct FROM {hist} h WHERE h.kind=?1 AND h.pct >= 10 AND h.at >= ?2 ORDER BY h.at DESC LIMIT 15"
        ),
        &cap_args,
    )?;
    let mut caps: Vec<f64> = cap_rows
        .iter()
        .filter_map(|r| {
            let c = r.get("cost").and_then(num_f);
            let p = r.get("pct").and_then(num_f);
            match (c, p) {
                (Some(c), Some(p)) if p != 0.0 && c > 0.0 => Some(c * 100.0 / p),
                _ => None,
            }
        })
        .collect();
    caps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let cap: Option<f64> = if caps.is_empty() {
        None
    } else {
        Some(caps[caps.len() / 2])
    };
    // far more spent than the ceiling allows for the official %: the plan changed, say nothing
    let spent = num_f(&at_cost).unwrap_or(0.0);
    let cap = cap.filter(|c| 100.0 * spent / c <= 2.0 * pct + 10.0);
    let reset_min = ((reset.with_timezone(&Utc) - now)
        .num_microseconds()
        .unwrap_or(0) as f64
        / 1e6
        / 60.0)
        .floor() as i64;
    let mut w = Obj::new();
    w.insert("kind".to_string(), val_s(kind));
    w.insert("pct".to_string(), val_f(pct));
    w.insert(
        "reset".to_string(),
        val_s(
            &timeutil::to_local(reset)
                .format("%Y-%m-%dT%H:%M")
                .to_string(),
        ),
    );
    w.insert("reset_min".to_string(), val_i(reset_min));
    w.insert(
        "cost".to_string(),
        now_.get("c").cloned().unwrap_or(val_i(0)),
    );
    w.insert(
        "tokens".to_string(),
        now_.get("t").cloned().unwrap_or(val_i(0)),
    );
    w.insert("cap".to_string(), cap.map(val_f).unwrap_or(Value::Null));
    w.insert("cap_n".to_string(), val_i(caps.len() as i64));
    w.insert("left".to_string(), Value::Null);
    w.insert("full".to_string(), Value::Bool(pct >= 100.0));
    w.insert("eta".to_string(), Value::Null);
    w.insert("pct_now".to_string(), Value::Null);
    if let Some(cap) = cap {
        let c_now = f_of(&now_, "c");
        // the official reading is the truth; local spend only adds what came after it
        let since_reading = (c_now - num_f(&at_cost).unwrap_or(c_now)).max(0.0);
        let pct_now = (pct + 100.0 * since_reading / cap).min(100.0);
        let left = cap * (100.0 - pct_now).max(0.0) / 100.0;
        w.insert("left".to_string(), val_f(left));
        w.insert("full".to_string(), Value::Bool(pct >= 100.0 || left <= 0.0));
        w.insert("pct_now".to_string(), val_f(pct_now));
        let hours = ((now - start.with_timezone(&Utc))
            .num_microseconds()
            .unwrap_or(0) as f64
            / 1e6
            / 3600.0)
            .max(0.25);
        let rate = c_now / hours;
        let elapsed_enough =
            (now - start.with_timezone(&Utc)).num_seconds() as f64 >= sp.num_seconds() as f64 * 0.1;
        if elapsed_enough && rate > 0.0 && left > 0.0 {
            let eta_us = (left / rate * 3600.0 * 1e6).round() as i64;
            let eta = now + Duration::microseconds(eta_us);
            if eta < reset.with_timezone(&Utc) {
                w.insert(
                    "eta".to_string(),
                    val_s(
                        &timeutil::to_local(utc_to_off(eta))
                            .format("%Y-%m-%dT%H:%M")
                            .to_string(),
                    ),
                );
            }
        }
    }
    for x in live.iter_mut().filter(|x| x["src"] == src) {
        let sid = x.get("session").cloned().unwrap_or(Value::Null);
        let sc = db::q(
            con,
            &format!(
                "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE session=? AND ts >= ? AND src='{}'",
                c_expr, src
            ),
            &[db::from_json(&sid), s(&iso_off(&start))],
        )?
        .into_iter()
        .next()
        .and_then(|r| r.get("c").cloned())
        .unwrap_or(val_i(0));
        if let Value::Object(m) = x {
            if !matches!(m.get("plan"), Some(Value::Object(_))) {
                m.insert("plan".to_string(), Value::Object(Obj::new()));
            }
            if let Some(Value::Object(plan)) = m.get_mut("plan") {
                let scf = num_f(&sc).unwrap_or(0.0);
                plan.insert(
                    kind.to_string(),
                    obj!{"cost" => sc.clone(), "pct" => cap.map(|c| val_f(100.0 * scf / c)).unwrap_or(Value::Null), "window" => Value::Bool(true)},
                );
            }
        }
    }
    Ok(w)
}

/// When a plan was read, and whether that reading stopped: a working source reads it with every reply, so an hour
/// of them without a new one means it did.
fn last_read(
    con: &Connection,
    source: &str,
    src: &str,
    seen: DateTime<FixedOffset>,
    now: DateTime<Utc>,
) -> Result<Obj, String> {
    let age_min = ((now - seen.with_timezone(&Utc))
        .num_microseconds()
        .unwrap_or(0) as f64
        / 1e6
        / 60.0)
        .floor() as i64;
    let stale = !db::q(
        con,
        "SELECT 1 FROM msgs WHERE src=? AND ts > ? LIMIT 1",
        &[s(src), s(&iso_off(&(seen + Duration::hours(1))))],
    )?
    .is_empty();
    let local = timeutil::to_local(seen);
    let mut out = Obj::new();
    out.insert("source".to_string(), val_s(source));
    out.insert("at".to_string(), val_s(&local.format("%H:%M").to_string()));
    out.insert(
        "read".to_string(),
        val_s(&local.format("%Y-%m-%dT%H:%M").to_string()),
    );
    out.insert("age_min".to_string(), val_i(age_min));
    out.insert("stale".to_string(), Value::Bool(stale));
    Ok(out)
}

/// The plan of Codex, from the limits it writes in its sessions; null when Codex was never used here.
fn codex_plan(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    c_expr: &str,
    tot: &str,
    live: &mut [Value],
    now: DateTime<Utc>,
) -> Result<Value, String> {
    let last = db::q(
        con,
        "SELECT at, kind, pct, start FROM plan_hist WHERE kind GLOB 'codex:*' AND at = (SELECT MAX(at) FROM plan_hist WHERE kind GLOB 'codex:*') ORDER BY CAST(substr(kind, 7) AS INTEGER)",
        &[],
    )?;
    let time = |r: &Obj, k: &str| timeutil::parse_iso_keep_offset(&str_of(r, k));
    let mut windows: Vec<Value> = Vec::new();
    let Some(at) = last.first().and_then(|r| time(r, "at")) else {
        if db::q(con, "SELECT 1 FROM msgs WHERE src='codex' LIMIT 1", &[])?.is_empty() {
            return Ok(Value::Null);
        }
        for kind in ["codex:300", "codex:10080"] {
            let w = rolling(con, ctx, app, c_expr, tot, live, kind, now)?;
            windows.push(Value::Object(w));
        }
        return Ok(obj! {"source" => Value::Null, "windows" => Value::Array(windows)});
    };
    for r in &last {
        let kind = str_of(r, "kind");
        let Some(start) = time(r, "start") else {
            continue;
        };
        let (pct, reset) = (f_of(r, "pct"), start + span_for(&kind));
        let w = window(con, ctx, app, c_expr, tot, live, &kind, pct, at, reset, now)?;
        windows.push(Value::Object(w));
    }
    let mut out = last_read(con, "Codex", "codex", at, now)?;
    out.insert("off".to_string(), Value::Bool(false));
    out.insert("windows".to_string(), Value::Array(windows));
    Ok(Value::Object(out))
}

/// The plan of Claude: its latest reading, and the windows that Claude Code says are used up whatever that one says.
/// In `codex`, the one of Codex.
pub fn plan_info(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    c_expr: &str,
    tot: &str,
    live: &mut [Value],
    now: DateTime<Utc>,
) -> Result<Obj, String> {
    let mut out = claude_reading(con, ctx, app, c_expr, tot, live, now)?;
    for kind in ["five_hour", "seven_day"] {
        let Some((at, reset)) = limits::used_up(con, kind, now)? else {
            continue;
        };
        let mut w = window(
            con, ctx, app, c_expr, tot, live, kind, 100.0, at, reset, now,
        )?;
        let since = timeutil::to_local(at).format("%Y-%m-%dT%H:%M").to_string();
        w.insert("limit_at".to_string(), val_s(&since));
        if let Some(Value::Array(windows)) = out.get_mut("windows") {
            windows.retain(|x| x["kind"] != kind);
            windows.push(Value::Object(w));
        }
    }
    let codex = codex_plan(con, ctx, app, c_expr, tot, live, now)?;
    out.insert("codex".to_string(), codex);
    Ok(out)
}

/// Plan usage from the latest sub-meter reading (5 h and week), and the estimated cap in $ eq.
fn claude_reading(
    con: &Connection,
    ctx: &Ctx,
    app: &App,
    c_expr: &str,
    tot: &str,
    live: &mut [Value],
    now: DateTime<Utc>,
) -> Result<Obj, String> {
    let mut fs: Vec<(String, std::time::SystemTime)> = Vec::new();
    for p in paths::glob_star(&app.paths.sub_meter_glob) {
        if let Ok(md) = std::fs::metadata(&p) {
            if let Ok(mt) = md.modified() {
                fs.push((p, mt));
            }
        }
    }
    if let Ok(md) = std::fs::metadata(&app.paths.plan_file) {
        if let Ok(mt) = md.modified() {
            fs.push((app.paths.plan_file.clone(), mt));
        }
    }
    fs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut d: Option<Obj> = None;
    let mut at: Option<DateTime<FixedOffset>> = None;
    // the newest reading that says something; a half-written or foreign file must not hide it
    let mut last_path = String::new();
    for (last, _) in fs.iter().rev() {
        if let Ok(Value::Object(m)) = read_json(std::path::Path::new(last)) {
            if !matches!(m.get("limits"), Some(Value::Array(l)) if !l.is_empty()) {
                continue;
            }
            if let Some(ms) = m.get("at").and_then(num_f) {
                let secs = ms / 1000.0;
                let whole = secs.floor();
                let nanos = ((secs - whole) * 1e9).round();
                if let Some(dt) = Utc
                    .timestamp_opt(whole as i64, nanos.clamp(0.0, 999_999_999.0) as u32)
                    .single()
                {
                    at = Some(utc_to_off(dt));
                    d = Some(m);
                    last_path = last.clone();
                    break;
                }
            }
        }
    }
    if d.is_none() || at.is_none() {
        let mut w1 = rolling(con, ctx, app, c_expr, tot, live, "five_hour", now)?;
        let mut w2 = rolling(con, ctx, app, c_expr, tot, live, "seven_day", now)?;
        let _ = (&mut w1, &mut w2);
        let mut out = Obj::new();
        out.insert("source".to_string(), Value::Null);
        out.insert(
            "windows".to_string(),
            Value::Array(vec![Value::Object(w1), Value::Object(w2)]),
        );
        return Ok(out);
    }
    let d = d.unwrap();
    let at = at.unwrap();
    let source = if last_path == app.paths.plan_file {
        "statusLine"
    } else {
        "sub-meter"
    };
    // `tokenometro statusline` keeps `at` while the % does not move, and leaves in `seen` when it last got it
    let seen = d
        .get("seen")
        .and_then(num_f)
        .and_then(|ms| Utc.timestamp_millis_opt(ms as i64).single())
        .map_or(at, |x| utc_to_off(x).max(at));
    let mut out = last_read(con, source, "claude", seen, now)?;
    let off = out["stale"] == true
        && crate::settings::read_settings(&app.paths.settings).is_ok_and(|st| {
            if source == "statusLine" {
                return !st.contains_key("statusLine");
            }
            st.get("enabledPlugins")
                .and_then(Value::as_object)
                .is_some_and(|m| {
                    let any = |v| {
                        m.iter()
                            .any(|(k, on)| k.starts_with("sub-meter@") && on.as_bool() == Some(v))
                    };
                    any(false) && !any(true)
                })
        });
    let mut windows: Vec<Value> = Vec::new();
    let limits = match d.get("limits") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    for lim in limits {
        let Some(lim_obj) = lim.as_object() else {
            continue;
        };
        let kind = match lim_obj.get("kind").and_then(|v| v.as_str()) {
            Some(k) if k == "five_hour" || k == "seven_day" => k.to_string(),
            _ => continue,
        };
        let raw_reset = match lim_obj.get("resetsAt").and_then(|v| v.as_str()) {
            Some(x) => x,
            None => continue,
        };
        let Some(reset) =
            timeutil::parse_iso_keep_offset(raw_reset).map(|t| utc_to_off(t.with_timezone(&Utc)))
        else {
            continue;
        };
        let pv = lim_obj.get("percentUsed").cloned().unwrap_or(val_i(0));
        let pv = if py_truthy(&pv) { pv } else { val_i(0) };
        let Some(pct) = py_float(&pv) else {
            continue;
        };
        let w = window(con, ctx, app, c_expr, tot, live, &kind, pct, at, reset, now)?;
        windows.push(Value::Object(w));
    }
    out.insert("off".to_string(), Value::Bool(off));
    out.insert("windows".to_string(), Value::Array(windows));
    Ok(out)
}

// ---------------------------------------------------------------- insights

/// Warnings ordered by weight in the cost. pct=None: not money (goes last).
pub fn insights(ctx: &Ctx, app: &App, r: &Obj) -> Vec<Value> {
    let k = r
        .get("kpi_range")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<(Option<f64>, Value)> = Vec::new();
    let cost = f_of(&k, "cost");
    let p = |x: f64| -> f64 {
        if cost != 0.0 {
            100.0 * x / cost
        } else {
            0.0
        }
    };
    let over = f_of(&k, "over");
    let big_sessions = k.get("big_sessions").cloned().unwrap_or(val_i(0));
    if over > 0.5 || i_of(&k, "big_sessions") != 0 {
        let b = k.get("big_top").and_then(|v| v.as_object()).cloned();
        let top = if let Some(b) = b {
            let peak = f_of(&b, "peak");
            let name = match b.get("title") {
                Some(v) if py_truthy(v) => py_str_value(v),
                _ => take_chars(&py_str_value(b.get("session").unwrap_or(&Value::Null)), 8),
            };
            ctx.trf(
                app,
                format!(
                    "; the largest reached {} ({})",
                    fmt_tok(ctx, app, peak),
                    name
                ),
                format!("; la mayor llegó a {} ({})", fmt_tok(ctx, app, peak), name),
            )
        } else {
            String::new()
        };
        let pct = p(over);
        let lvl = if pct >= 10.0 { "warn" } else { "info" };
        let text = ctx.trf(app,
            format!("Context above {}: ~{}. {} session(s) went over that size{}. It is the cost of resending that excess on every turn; compacting has its own cost (summary + rewriting the cache), so it is not a net saving.",
                fmt_tok(ctx, app, CTX_LIMIT as f64), ctx.money(app, over, 0), py_str_value(&big_sessions), top),
            format!("Contexto por encima de {}: ~{}. {} sesión(es) pasaron de ese tamaño{}. Es el coste de reenviar ese exceso en cada turno; compactar tiene su propio coste (resumen + reescribir la caché), así que no es ahorro neto.",
                fmt_tok(ctx, app, CTX_LIMIT as f64), ctx.money(app, over, 0), py_str_value(&big_sessions), top));
        out.push((
            Some(pct),
            obj! {"pct" => val_f(pct), "lvl" => val_s(lvl), "text" => val_s(&text)},
        ));
    }
    let c_cw = f_of(&k, "c_cw");
    if c_cw != 0.0 {
        let tw = if f_of(&k, "cw1h") + f_of(&k, "cw5") != 0.0 {
            f_of(&k, "cw1h") + f_of(&k, "cw5")
        } else {
            1.0
        };
        let ctx_or = if f_of(&k, "ctx") != 0.0 {
            f_of(&k, "ctx")
        } else {
            1.0
        };
        let pct = p(c_cw);
        let lvl = if pct >= 20.0 { "warn" } else { "info" };
        let long = f_of(&k, "cw1h");
        let (idle_en, idle_es) = if long <= 0.0 {
            ("5 minutes", "5 minutos")
        } else if long >= f_of(&k, "cw") {
            ("1 h", "1 h")
        } else {
            (
                "5 minutes or 1 h, by cache length,",
                "5 minutos o 1 h, según la caché,",
            )
        };
        let text = ctx.trf(app,
            format!("Cache write: {} with {}{}% of the tokens (1 h: {}%, costs 2× input). It is paid on compaction ({} times), on opening a session ({}), on switching model and after more than {idle_en} idle.",
                ctx.money(app, c_cw, 0), if 200.0 * tw / ctx_or < pct { "only " } else { "" }, ctx.fnum(app, 100.0 * tw / ctx_or, 1), pf(100.0 * f_of(&k, "cw1h") / tw, 0), py_str_value(k.get("compacts").unwrap_or(&Value::Null)), py_str_value(k.get("sessions").unwrap_or(&Value::Null))),
            format!("Escritura de caché: {} con {}el {}% de los tokens (1 h: {}%, cuesta 2× la entrada). Se paga al compactar ({} veces), al abrir sesión ({}), al cambiar de modelo y tras más de {idle_es} parado.",
                ctx.money(app, c_cw, 0), if 200.0 * tw / ctx_or < pct { "solo " } else { "" }, ctx.fnum(app, 100.0 * tw / ctx_or, 1), pf(100.0 * f_of(&k, "cw1h") / tw, 0), py_str_value(k.get("compacts").unwrap_or(&Value::Null)), py_str_value(k.get("sessions").unwrap_or(&Value::Null))));
        out.push((
            Some(pct),
            obj! {"pct" => val_f(pct), "lvl" => val_s(lvl), "text" => val_s(&text)},
        ));
    }
    let c_cr = f_of(&k, "c_cr");
    if c_cr != 0.0 {
        let pct = p(c_cr);
        let text = ctx.trf(app,
            format!("Cache read: {} ({}% of the context comes from cache). It is the price of resending the conversation: it drops with shorter conversations, not with more cache.",
                ctx.money(app, c_cr, 0), pf(f_of(&k, "cache_pct"), 0)),
            format!("Lectura de caché: {} (el {}% del contexto sale de caché). Es el precio de reenviar la conversación: baja con conversaciones más cortas, no con más caché.",
                ctx.money(app, c_cr, 0), pf(f_of(&k, "cache_pct"), 0)));
        out.push((
            Some(pct),
            obj! {"pct" => val_f(pct), "lvl" => val_s("info"), "text" => val_s(&text)},
        ));
    }
    let sub_cost = f_of(&k, "sub_cost");
    if sub_cost != 0.0 {
        let oa = r
            .get("opus_agents")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let cut = r
            .get("compare")
            .and_then(|v| v.as_object())
            .and_then(|m| m.get("cut"))
            .map(py_str_value)
            .unwrap_or_default();
        let oa_n = i_of(&oa, "n");
        let set = read_config(app)
            .get("subagent_model")
            .filter(|v| py_truthy(v))
            .map(py_str_value);
        let despite_en = set
            .as_ref()
            .map(|m| format!(", despite CLAUDE_CODE_SUBAGENT_MODEL={m}"))
            .unwrap_or_default();
        let despite_es = set
            .map(|m| format!(", pese a CLAUDE_CODE_SUBAGENT_MODEL={m}"))
            .unwrap_or_default();
        let extra = if oa_n != 0 {
            ctx.trf(
                app,
                format!(
                    " Note: {} subagent(s) on Opus since {} ({}){}.",
                    py_str_value(oa.get("n").unwrap_or(&Value::Null)),
                    cut,
                    ctx.money(app, f_of(&oa, "cost"), 1),
                    despite_en
                ),
                format!(
                    " Ojo: {} subagente(s) con Opus desde el {} ({}){}.",
                    py_str_value(oa.get("n").unwrap_or(&Value::Null)),
                    cut,
                    ctx.money(app, f_of(&oa, "cost"), 1),
                    despite_es
                ),
            )
        } else {
            ctx.trf(
                app,
                format!(" None on Opus since {}.", cut),
                format!(" Ninguno con Opus desde el {}.", cut),
            )
        };
        let pct = p(sub_cost);
        let lvl = if oa_n != 0 { "warn" } else { "info" };
        let text = ctx.trf(
            app,
            format!("Subagents: {}.{}", ctx.money(app, sub_cost, 0), extra),
            format!("Subagentes: {}.{}", ctx.money(app, sub_cost, 0), extra),
        );
        out.push((
            Some(pct),
            obj! {"pct" => val_f(pct), "lvl" => val_s(lvl), "text" => val_s(&text)},
        ));
    }
    let c_out = f_of(&k, "c_out");
    if c_out != 0.0 {
        let pct_think = 100.0 * f_of(&k, "think")
            / if f_of(&k, "out") != 0.0 {
                f_of(&k, "out")
            } else {
                1.0
            };
        let pct = p(c_out);
        let text = ctx.trf(
            app,
            format!(
                "Model output: {}, of which thinking is {}% (≈{}% of the total cost).",
                ctx.money(app, c_out, 0),
                pf(pct_think, 0),
                pf(p(f_of(&k, "c_think")), 0)
            ),
            format!(
                "Salida del modelo: {}, de la que el thinking es el {}% (≈{}% del coste total).",
                ctx.money(app, c_out, 0),
                pf(pct_think, 0),
                pf(p(f_of(&k, "c_think")), 0)
            ),
        );
        out.push((
            Some(pct),
            obj! {"pct" => val_f(pct), "lvl" => val_s("info"), "text" => val_s(&text)},
        ));
    }
    let prompts = f_of(&k, "prompts");
    if prompts != 0.0 {
        let text = ctx.trf(app,
            format!("Each message of yours: {} eq., {} turns of the main conversation + {} from subagents.",
                ctx.money(app, f_of(&k, "cost_per_prompt"), 2), ctx.fnum(app, f_of(&k, "main_turns") / prompts, 1), ctx.fnum(app, f_of(&k, "sub_turns") / prompts, 1)),
            format!("Cada mensaje tuyo: {} eq., {} turnos de la conversación principal + {} de subagentes.",
                ctx.money(app, f_of(&k, "cost_per_prompt"), 2), ctx.fnum(app, f_of(&k, "main_turns") / prompts, 1), ctx.fnum(app, f_of(&k, "sub_turns") / prompts, 1)));
        out.push((
            None,
            obj! {"pct" => Value::Null, "lvl" => val_s("info"), "text" => val_s(&text)},
        ));
    }
    if let Some(c) = r.get("compare").and_then(|v| v.as_object()) {
        let b = c
            .get("before")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let af = c
            .get("after")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        if py_truthy(b.get("prompts").unwrap_or(&Value::Null))
            && py_truthy(af.get("prompts").unwrap_or(&Value::Null))
        {
            let d = if f_of(&b, "cost_per_prompt") != 0.0 {
                100.0 * (f_of(&af, "cost_per_prompt") - f_of(&b, "cost_per_prompt"))
                    / f_of(&b, "cost_per_prompt")
            } else {
                0.0
            };
            let short = f_of(&af, "days") < 5.0;
            let cut = c.get("cut").map(py_str_value).unwrap_or_default();
            let b_days = py_str_value(b.get("days").unwrap_or(&Value::Null));
            let af_days = py_str_value(af.get("days").unwrap_or(&Value::Null));
            let text = ctx.trf(app,
                format!("Since {}: {} per message versus {} in the previous {} days ({}%).{}",
                    cut, ctx.money(app, f_of(&af, "cost_per_prompt"), 2), ctx.money(app, f_of(&b, "cost_per_prompt"), 2), b_days, pf_signed(d, 0),
                    if short { format!(" Short sample ({} day(s) per side): inconclusive, depends on the type of task.", af_days) } else { String::new() }),
                format!("Desde el {}: {} por mensaje frente a {} los {} días anteriores ({}%).{}",
                    cut, ctx.money(app, f_of(&af, "cost_per_prompt"), 2), ctx.money(app, f_of(&b, "cost_per_prompt"), 2), b_days, pf_signed(d, 0),
                    if short { format!(" Muestra corta ({} día(s) por lado): no concluyente, depende del tipo de tarea.", af_days) } else { String::new() }));
            out.push((
                None,
                obj! {"pct" => Value::Null, "lvl" => val_s("info"), "text" => val_s(&text)},
            ));
        }
        let ch = c.get("change").and_then(|v| v.as_object());
        if let Some((ch, cause)) = ch.and_then(|x| Some((x, x.get("cause")?.as_str()?))) {
            let cut = str_of(c, "cut");
            let (was, now) = (f_of(ch, "was"), f_of(ch, "now"));
            let [diff, was_m, now_m] = [(now - was).abs(), was, now].map(|v| ctx.money(app, v, 2));
            let (more, mas) = if now > was {
                ("more", "más")
            } else {
                ("less", "menos")
            };
            let text = ctx.trf(app,
                format!("Since {cut} you spend {diff} {more} per day ({was_m} → {now_m}), mostly because {cause}."),
                format!("Desde el {cut} gastas {diff} {mas} al día ({was_m} → {now_m}), sobre todo porque {cause}."));
            out.push((
                None,
                obj! {"pct" => Value::Null, "lvl" => val_s("info"), "text" => val_s(&text)},
            ));
        }
    }
    let tools = r
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_chars = f_of(&k, "tool_chars");
    if !tools.is_empty() && tool_chars != 0.0 {
        let t = tools[0].as_object().cloned().unwrap_or_default();
        let chars = f_of(&t, "chars");
        let text = ctx.trf(app,
            format!("{} is the tool that brings in the most text: {}% (~{} tokens). Not a direct cost (it is re-read from cache): it fills the context sooner.",
                py_str_value(t.get("name").unwrap_or(&Value::Null)), pf(100.0 * chars / tool_chars, 0), fmt_tok(ctx, app, chars / f_of(r, "chars_per_token"))),
            format!("{} es la herramienta que más texto mete: {}% (~{} tokens). No es coste directo (se relee de caché): llena antes el contexto.",
                py_str_value(t.get("name").unwrap_or(&Value::Null)), pf(100.0 * chars / tool_chars, 0), fmt_tok(ctx, app, chars / f_of(r, "chars_per_token"))));
        out.push((
            None,
            obj! {"pct" => Value::Null, "lvl" => val_s("info"), "text" => val_s(&text)},
        ));
    }
    out.sort_by(|a, b| {
        let ka = a.0.unwrap_or(-1.0);
        let kb = b.0.unwrap_or(-1.0);
        kb.partial_cmp(&ka).unwrap_or(std::cmp::Ordering::Equal)
    });
    out.into_iter().map(|(_, v)| v).collect()
}

// ---------------------------------------------------------------- update info

// From this release on Tokenometro is a single executable: updating is downloading it.
pub const RUST_FROM: &str = "0.9.0";
pub const RUST_HOW: &str =
    "download the release for your system, unpack it and run ./tokenometro install there (.\\tokenometro.exe install on Windows); if you use the old Claude Code plugin, uninstall it, or it brings the old version back";

pub fn update_info(app: &App) -> Result<Value, String> {
    if tenv("UPDATE_CHECK", "1") == "0" {
        return Ok(Value::Null);
    }
    let c = small_json(std::path::Path::new(&app.paths.update_file));
    let latest_raw = c.get("latest").cloned().unwrap_or(Value::Null);
    let latest_s = if py_truthy(&latest_raw) {
        // Python's _ver() calls re.findall on it: a truthy non-string makes data() fail with a 500.
        match &latest_raw {
            Value::String(s) => s.clone(),
            _ => return Err("expected string or bytes-like object".to_string()),
        }
    } else {
        String::new()
    };
    if crate::config::version_tuple(&latest_s) <= crate::config::version_tuple(&app.version) {
        return Ok(Value::Null);
    }
    let url = match c.get("url") {
        Some(v) if py_truthy(v) => v.clone(),
        _ => val_s(&format!("https://github.com/{}/releases", app.repo)),
    };
    Ok(obj! {
        "latest" => latest_raw,
        "current" => val_s(&app.version),
        "url" => url,
        "how" => val_s(RUST_HOW),
    })
}

// ---------------------------------------------------------------- recs_file_path

pub fn recs_file_path(app: &App, day: Option<&str>) -> String {
    let name = if app.lang_default == "es" {
        "mejoras"
    } else {
        "improvements"
    };
    let d = day
        .map(|x| x.to_string())
        .unwrap_or_else(|| timeutil::now_local().format("%Y-%m-%d").to_string());
    paths::join(&app.paths.reports, &format!("{}-{}.md", name, d))
}

// ---------------------------------------------------------------- data()

fn kpi(
    con: &Connection,
    since_day: &str,
    cw_cond: &str,
    ca: &[SqlArg],
    tot: &str,
    c_expr: &str,
    ov: &str,
    t_cr: &str,
    t_cw: &str,
    t_out: &str,
    t_think: &str,
    ctx_expr: &str,
) -> Result<Obj, String> {
    let ww = format!("day >= ?{}", cw_cond);
    let mut aa: Vec<SqlArg> = vec![s(since_day)];
    aa.extend(ca.iter().cloned());
    let r = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({tot}),0) tokens, COALESCE(SUM({c}),0) cost, COALESCE(SUM(cr),0) cr, COALESCE(SUM(inp+cw5+cw1h+cr),0) ctx, COUNT(*) turns, COUNT(DISTINCT session) sessions, COALESCE(SUM(out),0) out, COALESCE(SUM(think),0) think, COALESCE(SUM(CASE WHEN sidechain=1 THEN {c} END),0) sub_cost, COALESCE(SUM({ov}),0) over, COALESCE(SUM({tcr}),0) c_cr, COALESCE(SUM({tcw}),0) c_cw, COALESCE(SUM({tout}),0) c_out, COALESCE(SUM({tthink}),0) c_think, COALESCE(SUM(cw1h),0) cw1h, COALESCE(SUM(cw5),0) cw5, COALESCE(SUM(sidechain),0) sub_turns FROM msgs WHERE {ww}",
            tot = tot, c = c_expr, ov = ov, tcr = t_cr, tcw = t_cw, tout = t_out, tthink = t_think, ww = ww
        ),
        &aa,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let mut r = r;
    let main_turns = i_of(&r, "turns") - i_of(&r, "sub_turns");
    r.insert("main_turns".to_string(), val_i(main_turns));
    let mut comp_args: Vec<SqlArg> = vec![s(since_day)];
    comp_args.extend(aa.iter().cloned());
    let compacts = db::q(
        con,
        &format!(
            "SELECT COUNT(*) n FROM compacts WHERE sidechain=0 AND day >= ? AND session IN (SELECT DISTINCT session FROM msgs WHERE {})",
            ww
        ),
        &comp_args,
    )?
    .first()
    .map(|r| r.get("n").cloned().unwrap_or(val_i(0)))
    .unwrap_or(val_i(0));
    r.insert("compacts".to_string(), compacts);
    let big = db::q(
        con,
        &format!(
            "SELECT m.session, t.title, MAX(CASE WHEN m.sidechain=0 THEN {} END) peak FROM msgs m LEFT JOIN titles t ON t.session=m.session WHERE {} GROUP BY m.session HAVING peak > {} ORDER BY peak DESC",
            ctx_expr,
            ww.replace("day", "m.day").replace("client", "m.client").replace("src", "m.src"),
            CTX_LIMIT
        ),
        &aa,
    )?;
    let big_len = big.len() as i64;
    r.insert("big_sessions".to_string(), val_i(big_len));
    r.insert(
        "big_top".to_string(),
        big.into_iter()
            .next()
            .map(Value::Object)
            .unwrap_or(Value::Null),
    );
    let tool_chars = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM(result_chars),0) n FROM tools WHERE {}",
            ww
        ),
        &aa,
    )?
    .first()
    .map(|x| x.get("n").cloned().unwrap_or(val_i(0)))
    .unwrap_or(val_i(0));
    r.insert("tool_chars".to_string(), tool_chars);
    let prompts = db::q(
        con,
        &format!("SELECT COUNT(*) n FROM prompts WHERE {}", ww),
        &aa,
    )?
    .first()
    .map(|x| x.get("n").cloned().unwrap_or(val_i(0)))
    .unwrap_or(val_i(0));
    r.insert("prompts".to_string(), prompts.clone());
    let cr = f_of(&r, "cr");
    let ctxv = f_of(&r, "ctx");
    let cache_pct = if ctxv != 0.0 {
        val_f(100.0 * cr / ctxv)
    } else {
        val_i(0)
    };
    r.insert("cache_pct".to_string(), cache_pct);
    let cost = f_of(&r, "cost");
    let prompts_n = num_f(&prompts).unwrap_or(0.0);
    let cost_per_prompt = if prompts_n != 0.0 {
        val_f(cost / prompts_n)
    } else {
        val_i(0)
    };
    r.insert("cost_per_prompt".to_string(), cost_per_prompt);
    Ok(r)
}

fn period(
    con: &Connection,
    frm: &str,
    to: &str,
    c_expr: &str,
    ov: &str,
    ctx_expr: &str,
    cw_cond: &str,
    ca: &[SqlArg],
) -> Result<Obj, String> {
    let mut args: Vec<SqlArg> = vec![s(frm), s(to)];
    args.extend(ca.iter().cloned());
    let r = db::q(
        con,
        &format!(
            "SELECT COALESCE(SUM({}),0) cost, COUNT(*) turns, COALESCE(SUM(CASE WHEN sidechain=1 THEN {} END),0) sub_cost, COALESCE(SUM({}),0) over, AVG(CASE WHEN sidechain=0 THEN {} END) avg_ctx, COUNT(DISTINCT session) sessions FROM msgs WHERE day BETWEEN ? AND ?{}",
            c_expr, c_expr, ov, ctx_expr, cw_cond
        ),
        &args,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let mut r = r;
    let prompts = db::q(
        con,
        &format!(
            "SELECT COUNT(*) n FROM prompts WHERE day BETWEEN ? AND ?{}",
            cw_cond
        ),
        &args,
    )?
    .first()
    .map(|x| x.get("n").cloned().unwrap_or(val_i(0)))
    .unwrap_or(val_i(0));
    r.insert("prompts".to_string(), prompts.clone());
    let fd = parse_date(frm).ok_or_else(|| format!("Invalid isoformat string: '{}'", frm))?;
    let td = parse_date(to).ok_or_else(|| format!("Invalid isoformat string: '{}'", to))?;
    let n = (td - fd).num_days() + 1;
    let cost = f_of(&r, "cost");
    let prompts_n = num_f(&prompts).unwrap_or(0.0);
    let turns = f_of(&r, "turns");
    let sub_cost = f_of(&r, "sub_cost");
    let over = f_of(&r, "over");
    r.insert("frm".to_string(), val_s(frm));
    r.insert("to".to_string(), val_s(to));
    r.insert("days".to_string(), val_i(n));
    r.insert("cost_day".to_string(), val_f(cost / n as f64));
    r.insert(
        "cost_per_prompt".to_string(),
        if prompts_n != 0.0 {
            val_f(cost / prompts_n)
        } else {
            val_i(0)
        },
    );
    r.insert(
        "turns_per_prompt".to_string(),
        if prompts_n != 0.0 {
            val_f(turns / prompts_n)
        } else {
            val_i(0)
        },
    );
    r.insert(
        "sub_pct".to_string(),
        if cost != 0.0 {
            val_f(100.0 * sub_cost / cost)
        } else {
            val_i(0)
        },
    );
    r.insert(
        "over_pct".to_string(),
        if cost != 0.0 {
            val_f(100.0 * over / cost)
        } else {
            val_i(0)
        },
    );
    Ok(r)
}

/// The 365 days ending on `today`, only those with activity. `first` is the oldest day on record for
/// anyone: before it nothing is known, which is not the same as having spent nothing.
pub fn year(app: &App, ctx: &Ctx, client: &str, today: NaiveDate) -> Result<Obj, String> {
    year_by(app, ctx, client, today, ALL)
}

/// Same year for one agent (one of `SOURCES`); any other `src` means all of them.
pub fn year_by(
    app: &App,
    ctx: &Ctx,
    client: &str,
    today: NaiveDate,
    src: &str,
) -> Result<Obj, String> {
    maybe_ingest(app, 20.0)?;
    let con = db::connect(app)?;
    let c_expr = cost_expr_for(&load_prices(&app.paths), &db::models(&con)?);
    let from = timeutil::add_days(today, -364)
        .format("%Y-%m-%d")
        .to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let mut w = "day BETWEEN ? AND ?".to_string();
    let mut a: Vec<SqlArg> = vec![s(&from), s(&to)];
    if client != ALL {
        w += " AND client = ?";
        a.push(s(client));
    }
    if SOURCES.contains(&src) {
        w += " AND src = ?";
        a.push(s(src));
    }
    let days = db::q(
        &con,
        &format!(
            "SELECT day, SUM({}) cost, SUM(inp+cw5+cw1h+cr+out) tokens FROM msgs WHERE {} GROUP BY day ORDER BY day",
            c_expr, w
        ),
        &a,
    )?;
    let first = db::q(&con, "SELECT MIN(day) first FROM msgs", &[])?;
    let mut res = Obj::new();
    res.insert("from".to_string(), val_s(&from));
    res.insert("to".to_string(), val_s(&to));
    res.insert(
        "first".to_string(),
        first
            .first()
            .and_then(|r| r.get("first").cloned())
            .unwrap_or(Value::Null),
    );
    res.insert("currency".to_string(), ctx.currency(app).to_value());
    res.insert(
        "days".to_string(),
        Value::Array(days.into_iter().map(Value::Object).collect()),
    );
    Ok(res)
}

/// Longest run of consecutive dates; `days` comes sorted and without repeats.
pub fn longest_streak(days: &[NaiveDate]) -> i64 {
    let (mut best, mut run) = (0, 0);
    let mut prev: Option<NaiveDate> = None;
    for &d in days {
        run = if prev.is_some_and(|p| timeutil::days_between(d, p) == 1) {
            run + 1
        } else {
            1
        };
        best = best.max(run);
        prev = Some(d);
    }
    best
}

/// The year in aggregates for the card people share: it must never carry projects, clients, branches,
/// titles or paths.
pub fn year_card(app: &App, ctx: &Ctx, today: NaiveDate) -> Result<Value, String> {
    let y = year(app, ctx, ALL, today)?;
    let con = db::connect(app)?;
    let (from, to, first) = (str_of(&y, "from"), str_of(&y, "to"), str_of(&y, "first"));
    let rows: Vec<&Obj> = y["days"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let val = |r: &Obj, k: &str| r.get(k).and_then(num_f).unwrap_or(0.0);
    // same quarters as the calendar of the dashboard
    let mut paid: Vec<f64> = rows
        .iter()
        .map(|r| val(r, "cost"))
        .filter(|v| *v > 0.0)
        .collect();
    paid.sort_by(f64::total_cmp);
    let cuts: Vec<f64> = (1..=3)
        .filter_map(|q| {
            paid.get((q * paid.len()).div_ceil(4).wrapping_sub(1))
                .copied()
        })
        .collect();
    let level = |v: f64| {
        if v > 0.0 {
            1 + cuts.iter().filter(|c| v > **c).count() as i64
        } else {
            0
        }
    };
    let mut busiest: Option<&Obj> = None;
    for &r in &rows {
        if val(r, "tokens") > busiest.map_or(0.0, |b| val(b, "tokens")) {
            busiest = Some(r);
        }
    }
    let dates: Vec<NaiveDate> = rows
        .iter()
        .filter_map(|r| parse_date(&str_of(r, "day")))
        .collect();
    let models = db::q(
        &con,
        "SELECT model, SUM(inp+cw5+cw1h+cr+out) tokens FROM msgs WHERE day BETWEEN ? AND ? \
         GROUP BY model HAVING tokens > 0 ORDER BY tokens DESC, model LIMIT 1",
        &[s(&from), s(&to)],
    )?;
    let sources = db::q(
        &con,
        "SELECT DISTINCT src FROM msgs WHERE day BETWEEN ? AND ? ORDER BY src",
        &[s(&from), s(&to)],
    )?;
    // a Bedrock or Vertex model is a path that starts with the account it is billed to
    let top_model = models.first().map_or(Value::Null, |r| {
        let m = str_of(r, "model");
        val_s(m.rsplit('/').next().unwrap_or(&m))
    });
    let covered = parse_date(first.as_str().max(from.as_str()))
        .filter(|_| !first.is_empty())
        .map_or(0, |d| timeutil::days_between(today, d).max(0) + 1);
    Ok(obj! {
        "from" => val_s(&from),
        "to" => val_s(&to),
        "first" => y["first"].clone(),
        "days_covered" => val_i(covered),
        "currency" => y["currency"].clone(),
        "tokens" => val_f(rows.iter().map(|r| val(r, "tokens")).sum()),
        "cost" => val_f(rows.iter().map(|r| val(r, "cost")).sum()),
        "sources" => Value::Array(sources.iter().map(|r| r["src"].clone()).collect()),
        "top_model" => top_model,
        "busiest_day" => busiest.map_or(Value::Null, |r| Value::Object(r.clone())),
        "streak" => val_i(longest_streak(&dates)),
        "active_days" => val_i(dates.len() as i64),
        "savings" => recs::savings(&con, &[])?["total"].clone(),
        "days" => Value::Array(rows.iter().map(|r| obj! {
            "day" => r["day"].clone(),
            "level" => val_i(level(val(r, "cost"))),
        }).collect()),
    })
}

/// The dashboard payload.
pub fn data(app: &App, ctx: &Ctx, days: i64, client: &str, cut: &str) -> Result<Obj, String> {
    data_by(app, ctx, days, client, cut, ALL)
}

/// The dashboard payload of one agent (one of `SOURCES`); any other `src` means all of them.
/// The last answers to /api/data: filters -> (state of the files when computed, when, body).
#[derive(Default)]
pub struct Cache(std::collections::HashMap<String, (String, std::time::Instant, String)>);

/// Everything an answer is made of that can change while the server runs.
fn state_of(app: &App) -> String {
    let p = &app.paths;
    let wal = format!("{}-wal", p.db);
    let files = [
        &p.db,
        &wal,
        &p.prices,
        &p.prices_local,
        &p.litellm_file,
        &p.clients_file,
        &p.settings,
        &p.plan_file,
        &p.update_file,
    ];
    let mut out = crate::timeutil::today_local().to_string();
    for f in files {
        let meta = std::fs::metadata(f).ok();
        let at = meta.as_ref().and_then(|m| m.modified().ok());
        out.push_str(&format!("|{:?}:{:?}", at, meta.map(|m| m.len())));
    }
    out
}

/// The body for `key`, computed again only when something it is made of has changed.
pub fn cached(
    app: &App,
    key: &str,
    compute: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    maybe_ingest(app, 20.0)?;
    let now = state_of(app);
    let lock = || app.data_cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((state, at, body)) = lock().0.get(key) {
        // the clock moves too (plan windows, CLAUDE.md files…): nothing is kept for long
        if *state == now && at.elapsed().as_secs() < 300 {
            return Ok(body.clone());
        }
    }
    let body = compute()?;
    let mut cache = lock();
    if cache.0.len() >= 24 {
        cache.0.clear();
    }
    // computing writes to the database itself (plan readings, card history)
    let after = state_of(app);
    cache.0.insert(
        key.to_string(),
        (after, std::time::Instant::now(), body.clone()),
    );
    Ok(body)
}

/// What the part of the context above the limit cost in a reply.
fn over_expr(t: &Obj) -> String {
    format!(
        "(CASE WHEN sidechain=0 AND {ctx}>{limit} THEN ({tcr}+{tcw}+{tinp})*(1-{limit}.0/{ctx}) ELSE 0 END)",
        ctx = "(inp+cw5+cw1h+cr)",
        limit = CTX_LIMIT,
        tcr = str_of(t, "cr"),
        tcw = str_of(t, "cw"),
        tinp = str_of(t, "inp")
    )
}

/// The costliest sessions among the replies of `w`, as the list shows them: all but `fit`.
pub(crate) fn costliest_sessions(
    con: &Connection,
    c_expr: &str,
    t: &Obj,
    w: &str,
    a: &[SqlArg],
    since: &str,
) -> Result<Vec<Obj>, String> {
    let [t_inp, t_out, t_cr, t_cw] = ["inp", "out", "cr", "cw"].map(|k| str_of(t, k));
    let t_think = t_out.replace("out*", "think*");
    let mut sessions = db::q(
        con,
        &format!(
            "SELECT m.session, (SELECT t.title FROM titles t WHERE t.session=m.session) title, (SELECT f.project FROM msgs f WHERE f.session=m.session GROUP BY f.project ORDER BY COUNT(*) DESC LIMIT 1) project, MIN(m.src) src, MIN(m.ts) first, MAX(m.ts) last, SUM(CASE WHEN m.sidechain=0 THEN 1 ELSE 0 END) turns, SUM({}) cost, MAX(CASE WHEN m.sidechain=0 THEN m.inp+m.cw5+m.cw1h+m.cr END) peak_ctx, SUM(CASE WHEN m.sidechain=1 THEN {} ELSE 0 END) sub_cost, SUM(CASE WHEN m.sidechain=0 THEN {} ELSE 0 END) c_cr, SUM(CASE WHEN m.sidechain=0 THEN {} ELSE 0 END) c_cw, SUM(CASE WHEN m.sidechain=0 THEN {} ELSE 0 END) c_inp, SUM(CASE WHEN m.sidechain=0 THEN {} - {} ELSE 0 END) c_out, SUM(CASE WHEN m.sidechain=0 THEN {} ELSE 0 END) c_think, SUM({}) over, (SELECT COUNT(*) FROM prompts p WHERE p.session=m.session AND p.day >= '{since}') prompts, (SELECT COUNT(*) FROM compacts c WHERE c.session=m.session AND c.sidechain=0 AND c.day >= '{since}') compacts FROM msgs m WHERE {} GROUP BY m.session ORDER BY cost DESC LIMIT {SESSIONS_SHOWN}",
            c_expr, c_expr, t_cr, t_cw, t_inp, t_out, t_think, t_think, over_expr(t), w
        ),
        a,
    )?;
    let ids: Vec<Value> = sessions
        .iter()
        .map(|x| x.get("session").cloned().unwrap_or(Value::Null))
        .collect();
    if !ids.is_empty() {
        let tw = format!("{} AND session IN ({})", w, vec!["?"; ids.len()].join(","));
        let mut targs: Vec<SqlArg> = a.to_vec();
        targs.extend(ids.iter().map(db::from_json));
        let top_rows = db::q(
            con,
            &format!("SELECT session, name, COUNT(*) calls, SUM(result_chars) chars FROM tools WHERE {} GROUP BY session, name", tw),
            &targs,
        )?;
        let mut top: Vec<(String, Obj)> = Vec::new();
        for r in &top_rows {
            let sid = str_of(r, "session");
            let chars = r.get("chars").and_then(num_f).unwrap_or(0.0);
            match top.iter_mut().find(|(s, _)| *s == sid) {
                Some((_, cur)) => {
                    if chars > cur.get("chars").and_then(num_f).unwrap_or(0.0) {
                        *cur = r.clone();
                    }
                }
                None => {
                    if chars > 0.0 {
                        top.push((sid, r.clone()));
                    }
                }
            }
        }
        for x in sessions.iter_mut() {
            let sid = str_of(x, "session");
            let tt = top.iter().find(|(s, _)| *s == sid).map(|(_, r)| r.clone());
            let val = match tt {
                Some(t) => obj! {
                    "name" => t.get("name").cloned().unwrap_or(Value::Null),
                    "calls" => t.get("calls").cloned().unwrap_or(Value::Null),
                    "chars" => t.get("chars").cloned().unwrap_or(Value::Null),
                },
                None => Value::Null,
            };
            x.insert("top_tool".to_string(), val);
        }
    }
    Ok(sessions)
}

/// Adds the model that would have been enough for each session, from what `model_fit` found.
pub(crate) fn add_fit(sessions: &mut [Obj], fits: &Obj) {
    for x in sessions {
        let fit = fits
            .get("by_session")
            .and_then(|v| v.get(str_of(x, "session")));
        x.insert("fit".to_string(), fit.cloned().unwrap_or(Value::Null));
    }
}

pub fn data_by(
    app: &App,
    ctx: &Ctx,
    days: i64,
    client: &str,
    cut: &str,
    src: &str,
) -> Result<Obj, String> {
    maybe_ingest(app, 20.0)?;
    let con = db::connect(app)?;
    let prices = load_prices(&app.paths);
    let c_expr = cost_expr_for(&prices, &db::models(&con)?);
    let terms = cost_terms_for(&prices, &db::models(&con)?);
    let mut t = Obj::new();
    for (k, v) in terms {
        t.insert(k, val_s(&v));
    }
    let t_inp = t
        .get("inp")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let t_out = t
        .get("out")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let t_cr = t
        .get("cr")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let t_cw = t
        .get("cw")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let t_think = t_out.replace("out*", "think*");
    let ctx_expr = "(inp+cw5+cw1h+cr)";
    let tot_expr = "inp+cw5+cw1h+cr+out";
    let ov = over_expr(&t);
    let today_date = timeutil::today_local();
    let today = today_date.format("%Y-%m-%d").to_string();
    let since = (today_date - Duration::days(days - 1))
        .format("%Y-%m-%d")
        .to_string();
    let one_agent = SOURCES.contains(&src);
    let mut cw_cond = String::new();
    let mut ca: Vec<SqlArg> = Vec::new();
    if client != ALL {
        cw_cond += " AND client = ?";
        ca.push(s(client));
    }
    if one_agent {
        cw_cond += " AND src = ?";
        ca.push(s(src));
    }
    let cw_cond = cw_cond.as_str();
    let w = format!("day >= ?{}", cw_cond);
    let mut a: Vec<SqlArg> = vec![s(&since)];
    a.extend(ca.iter().cloned());
    // each agent gets its own improvement cards: Claude's read Claude Code's settings, the others read their own
    let wc = format!("{} AND src = 'claude'", w);
    // after travelling west the records of "tomorrow" are not today's
    let only_today = format!("{cw_cond} AND day <= '{today}'");
    let kpi_today = kpi(
        &con,
        &today,
        &only_today,
        &ca,
        tot_expr,
        &c_expr,
        &ov,
        &t_cr,
        &t_cw,
        &t_out,
        &t_think,
        ctx_expr,
    )?;
    let pace_res = pace(&con, ctx, app, &c_expr, cw_cond, &ca, None)?;
    let kpi_range = kpi(
        &con, &since, cw_cond, &ca, tot_expr, &c_expr, &ov, &t_cr, &t_cw, &t_out, &t_think,
        ctx_expr,
    )?;
    let mut res = Obj::new();
    res.insert(
        "generated".to_string(),
        val_s(
            &timeutil::now_local()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        ),
    );
    res.insert("days".to_string(), val_i(days));
    res.insert("client".to_string(), val_s(client));
    res.insert("src".to_string(), val_s(if one_agent { src } else { ALL }));
    res.insert("kpi_today".to_string(), Value::Object(kpi_today));
    res.insert("pace".to_string(), Value::Object(pace_res));
    res.insert("kpi_range".to_string(), Value::Object(kpi_range.clone()));
    // the plan is of the whole account: with one client it would blame it for what the others spent
    let hits = if client == ALL {
        limits::history(&con, &c_expr, &since, |x| !one_agent || x == src)?
    } else {
        Vec::new()
    };
    res.insert("plan_hits".to_string(), Value::Array(hits));
    let daily = db::q(
        &con,
        &format!(
            "SELECT day, SUM(inp) inp, SUM(cw5+cw1h) cw, SUM(cr) cr, SUM(out) out, SUM({}) cost, SUM({}) c_cr, SUM({}) c_cw, SUM({}) c_inp, SUM({}) c_out, SUM(CASE WHEN sidechain=0 THEN inp+cw5+cw1h+cr END)*1.0 / NULLIF(SUM(CASE WHEN sidechain=0 THEN 1 END),0) avg_ctx, SUM(think) think FROM msgs WHERE {} GROUP BY day ORDER BY day",
            c_expr, t_cr, t_cw, t_inp, t_out, w
        ),
        &a,
    )?;
    res.insert(
        "daily".to_string(),
        Value::Array(daily.into_iter().map(Value::Object).collect()),
    );
    let models = db::q(
        &con,
        &format!(
            "SELECT model, COUNT(*) turns, SUM({}) tokens, SUM({}) cost, SUM(think) think, SUM(out) out, MIN(src) src, SUM(usd IS NULL) guessed FROM msgs WHERE {} GROUP BY model ORDER BY cost DESC",
            tot_expr, c_expr, w
        ),
        &a,
    )?;
    res.insert(
        "models".to_string(),
        Value::Array(models.iter().cloned().map(Value::Object).collect()),
    );
    // two efforts can only be compared with the same model
    for (key, by) in [
        ("efforts", "src, model, effort"),
        ("origins", "src, origin"),
    ] {
        let list = db::q(
            &con,
            &format!(
                "SELECT {by}, COUNT(*) turns, COUNT(DISTINCT session) sessions, SUM({c_expr}) cost FROM msgs WHERE {w} \
                 GROUP BY {by} ORDER BY cost DESC"
            ),
            &a,
        )?;
        let list = list.into_iter().map(Value::Object).collect();
        res.insert(key.to_string(), Value::Array(list));
    }
    let sources = db::q(
        &con,
        &format!(
            "SELECT src, SUM({}) tokens, SUM({}) cost, COUNT(DISTINCT session) sessions FROM msgs WHERE {} GROUP BY src ORDER BY cost DESC",
            tot_expr, c_expr, w
        ),
        &a,
    )?;
    res.insert(
        "sources".to_string(),
        Value::Array(sources.into_iter().map(Value::Object).collect()),
    );
    let clients = db::q(
        &con,
        &format!(
            "SELECT client, SUM({}) tokens, SUM({}) cost, COUNT(DISTINCT session) sessions FROM msgs WHERE {} GROUP BY client ORDER BY cost DESC",
            tot_expr, c_expr, w
        ),
        &a,
    )?;
    res.insert(
        "clients".to_string(),
        Value::Array(clients.into_iter().map(Value::Object).collect()),
    );
    let mut sessions = costliest_sessions(&con, &c_expr, &t, &w, &a, &since)?;
    let tools = db::q(
        &con,
        &format!(
            "SELECT name, COUNT(*) calls, SUM(result_chars) chars, AVG(result_chars) avg_chars, MAX(result_chars) max_chars, SUM(is_error) errors, SUM(sidechain) in_sub FROM tools WHERE {} GROUP BY name ORDER BY chars DESC LIMIT 18",
            w
        ),
        &a,
    )?;
    res.insert(
        "tools".to_string(),
        Value::Array(tools.into_iter().map(Value::Object).collect()),
    );

    // compare
    let cutd = match parse_date(cut) {
        Some(d) => d.min(today_date),
        None => parse_date(&app.cut_default())
            .ok_or_else(|| format!("Invalid isoformat string: '{}'", app.cut_default()))?,
    };
    // today is not over: it only counts when it is all there is since the date
    let last = (today_date - Duration::days(1)).max(cutd);
    let n_days = (last - cutd).num_days() + 1;
    let [before_frm, before_to, cutd_iso, last_iso] = [
        cutd - Duration::days(n_days),
        cutd - Duration::days(1),
        cutd,
        last,
    ]
    .map(|d| d.format("%Y-%m-%d").to_string());
    let mut before = period(
        &con,
        &before_frm,
        &before_to,
        &c_expr,
        &ov,
        ctx_expr,
        cw_cond,
        &ca,
    )?;
    let after = period(
        &con, &cutd_iso, &last_iso, &c_expr, &ov, ctx_expr, cw_cond, &ca,
    )?;
    // a "before" the records do not cover whole is averaged over the days they do cover
    let since = first_day(&con)?;
    if let Some(d) = since.filter(|d| d.format("%Y-%m-%d").to_string() > before_frm) {
        let days = (cutd - d).num_days().clamp(0, n_days);
        let cost = f_of(&before, "cost");
        before.insert("days".to_string(), val_i(days));
        before.insert("cost_day".to_string(), val_f(cost / days.max(1) as f64));
        before.insert("partial".to_string(), Value::Bool(true));
    }
    let why = change(
        &con,
        app,
        ctx,
        &t,
        [&before_frm, &cutd_iso, &last_iso],
        [f_of(&before, "days").max(1.0), n_days as f64],
        cw_cond,
        &ca,
    )?;
    res.insert(
        "compare".to_string(),
        obj!{"cut" => val_s(&cutd_iso), "before" => Value::Object(before), "after" => Value::Object(after), "change" => why.json(app, ctx)},
    );

    // Subagents one by one
    let mut ag = db::q(
        &con,
        &format!(
            "SELECT agent, session, MIN(src) src, GROUP_CONCAT(DISTINCT model) models, COUNT(*) turns, SUM({}) cost, MAX({}) peak_ctx, MIN(ts) first FROM msgs WHERE sidechain=1 AND agent IS NOT NULL AND {} GROUP BY agent ORDER BY cost DESC LIMIT 15",
            c_expr, ctx_expr, w
        ),
        &a,
    )?;
    if !ag.is_empty() {
        let ph = vec!["?"; ag.len()].join(",");
        let agent_args: Vec<SqlArg> = ag
            .iter()
            .map(|r| db::from_json(r.get("agent").unwrap_or(&Value::Null)))
            .collect();
        let tch_rows = db::q(
            &con,
            &format!(
                "SELECT y.agent, COUNT(*) calls, SUM(x.result_chars) chars FROM tools x JOIN msgs y ON y.id=x.msg_id WHERE y.agent IN ({}) GROUP BY y.agent",
                ph
            ),
            &agent_args,
        )?;
        let session_args: Vec<SqlArg> = ag
            .iter()
            .map(|r| db::from_json(r.get("session").unwrap_or(&Value::Null)))
            .collect();
        let title_rows = db::q(
            &con,
            &format!(
                "SELECT session, title FROM titles WHERE session IN ({})",
                ph
            ),
            &session_args,
        )?;
        for r in ag.iter_mut() {
            let session = r.get("session").cloned().unwrap_or(Value::Null);
            let agent = r.get("agent").cloned().unwrap_or(Value::Null);
            let meta = if str_of(r, "src") == "claude" {
                known_agent_meta(&con, &app.paths, Some(&session), Some(&agent))
            } else {
                obj! {"agentType" => val_s(agent_name(&str_of(r, "src")))}
            };
            let agent_key = py_str_value(&agent);
            let tch = tch_rows.iter().find(|x| str_of(x, "agent") == agent_key);
            let calls = tch
                .and_then(|x| x.get("calls"))
                .cloned()
                .unwrap_or(val_i(0));
            let chars = tch
                .and_then(|x| x.get("chars"))
                .cloned()
                .unwrap_or(val_i(0));
            let session_key = py_str_value(&session);
            let title = title_rows
                .iter()
                .find(|x| str_of(x, "session") == session_key)
                .and_then(|x| x.get("title"))
                .cloned();
            r.insert(
                "type".to_string(),
                meta.get("agentType").cloned().unwrap_or(Value::Null),
            );
            r.insert(
                "description".to_string(),
                meta.get("description").cloned().unwrap_or(Value::Null),
            );
            r.insert("title".to_string(), title.unwrap_or(Value::Null));
            r.insert("calls".to_string(), calls);
            r.insert("chars".to_string(), chars);
        }
    }
    res.insert(
        "agents".to_string(),
        Value::Array(ag.into_iter().map(Value::Object).collect()),
    );
    for (key, of) in [
        ("sessions_total", "COUNT(DISTINCT session)"),
        (
            "agents_total",
            "COUNT(DISTINCT CASE WHEN sidechain=1 THEN agent END)",
        ),
    ] {
        let n = db::q(&con, &format!("SELECT {of} n FROM msgs WHERE {w}"), &a)?;
        res.insert(
            key.to_string(),
            val_i(n.first().map_or(0, |r| i_of(r, "n"))),
        );
    }
    let mut oa_args: Vec<SqlArg> = vec![s(&cutd_iso)];
    oa_args.extend(a.iter().cloned());
    let opus_agents = db::q(
        &con,
        &format!(
            "SELECT COUNT(DISTINCT COALESCE(agent, session)) n, COALESCE(SUM({}),0) cost FROM msgs WHERE sidechain=1 AND model LIKE '%opus%' AND day >= ? AND {}",
            c_expr, wc
        ),
        &oa_args,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    res.insert("opus_agents".to_string(), Value::Object(opus_agents));

    // Sessions active right now (independent of the selected period)
    let since_ts = (Utc::now() - Duration::minutes(LIVE_MIN))
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string();
    let mut la: Vec<SqlArg> = vec![s(&since_ts)];
    la.extend(ca.iter().cloned());
    let live_sids = db::q(
        &con,
        &format!("SELECT DISTINCT session FROM msgs WHERE ts >= ?{}", cw_cond),
        &la,
    )?;
    let mut live: Vec<Value> = Vec::new();
    for row in &live_sids {
        let sid = row.get("session").cloned().unwrap_or(Value::Null);
        let last = db::q(
            &con,
            &format!("SELECT {} ctx, ts, model, project FROM msgs WHERE session=? AND sidechain=0 ORDER BY ts DESC LIMIT 1", ctx_expr),
            &[db::from_json(&sid)],
        )?
        .into_iter()
        .next()
        .unwrap_or_default();
        let tot_ = db::q(
            &con,
            &format!(
                "SELECT SUM({}) cost, SUM({}) over, SUM(CASE WHEN sidechain=1 THEN {} ELSE 0 END) sub_cost, MIN(src) src FROM msgs WHERE session=?",
                c_expr, ov, c_expr
            ),
            &[db::from_json(&sid)],
        )?
        .into_iter()
        .next()
        .unwrap_or_default();
        let tt = db::q(
            &con,
            "SELECT title FROM titles WHERE session=?",
            &[db::from_json(&sid)],
        )?
        .into_iter()
        .next()
        .and_then(|r| r.get("title").cloned());
        let compacts = db::q(
            &con,
            "SELECT COUNT(*) FROM compacts WHERE sidechain=0 AND session=?",
            &[db::from_json(&sid)],
        )?
        .into_iter()
        .next()
        .and_then(|r| r.values().next().cloned())
        .unwrap_or(val_i(0));
        let prompts = db::q(
            &con,
            "SELECT COUNT(*) FROM prompts WHERE session=?",
            &[db::from_json(&sid)],
        )?
        .into_iter()
        .next()
        .and_then(|r| r.values().next().cloned())
        .unwrap_or(val_i(0));
        let mut obj = Obj::new();
        obj.insert("session".to_string(), sid.clone());
        obj.insert("title".to_string(), tt.unwrap_or(Value::Null));
        for (k, v) in &last {
            obj.insert(k.clone(), v.clone());
        }
        for (k, v) in &tot_ {
            obj.insert(k.clone(), v.clone());
        }
        obj.insert("compacts".to_string(), compacts);
        obj.insert("prompts".to_string(), prompts);
        let last_ctx = last.get("ctx").and_then(num_f).unwrap_or(0.0);
        obj.insert(
            "warn_ctx".to_string(),
            Value::Bool(last_ctx > compact_limit(app).unwrap_or(CTX_LIMIT) as f64),
        );
        let cost_v = tot_
            .get("cost")
            .filter(|v| py_truthy(v))
            .and_then(num_f)
            .unwrap_or(0.0);
        obj.insert("warn_cost".to_string(), Value::Bool(cost_v > app.cost_warn));
        live.push(Value::Object(obj));
    }
    live.sort_by(|x, y| {
        let tx = x.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        let ty = y.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        ty.cmp(tx)
    });
    res.insert("live".to_string(), Value::Array(live.clone()));
    let mut tha: Vec<SqlArg> = vec![s(&today)];
    tha.extend(ca.iter().cloned());
    let today_hours = db::q(
        &con,
        &format!(
            "SELECT hour, SUM({}) cost FROM msgs WHERE day=?{} GROUP BY hour",
            c_expr, cw_cond
        ),
        &tha,
    )?;
    res.insert(
        "today_hours".to_string(),
        Value::Array(today_hours.into_iter().map(Value::Object).collect()),
    );
    res.insert(
        "limits".to_string(),
        obj!{"ctx" => val_i(CTX_LIMIT), "compact" => compact_limit(app).map(val_i).unwrap_or(Value::Null), "cost_warn" => val_f(app.cost_warn), "live_min" => val_i(LIVE_MIN)},
    );
    let ing = {
        let st = app.ingest_state.lock().unwrap_or_else(|e| e.into_inner());
        let n = st.errors.len() as i64;
        let file = st
            .errors
            .first()
            .map(|(p, _)| paths::basename(p))
            .unwrap_or_default();
        let error = st
            .errors
            .first()
            .map(|(_, e)| e.clone())
            .unwrap_or_default();
        obj! {"n" => val_i(n), "file" => val_s(&file), "error" => val_s(&error)}
    };
    res.insert("ingest_errors".to_string(), ing);
    let unreadable: Vec<Value> = crate::pyfmt::file_errors()
        .iter()
        .map(|(file, error)| obj! {"file" => val_s(file), "error" => val_s(error)})
        .collect();
    res.insert("file_errors".to_string(), Value::Array(unreadable));

    let branches_res = branches(&con, ctx, app, &w, &a, &c_expr)?;
    res.insert(
        "branches".to_string(),
        Value::Array(branches_res.into_iter().map(Value::Object).collect()),
    );
    let agents: Vec<String> = db::q(
        &con,
        &format!("SELECT DISTINCT src FROM msgs WHERE {} ORDER BY src", w),
        &a,
    )?
    .iter()
    .map(|r| str_of(r, "src"))
    .collect();
    // with several agents in the period, the first one that logs what it loads: Claude Code, Codex or Pi
    let logs = |x: &&String| ["claude", "codex", "pi"].contains(&x.as_str());
    let loader = match agents.iter().find(logs).or(agents.first()) {
        Some(x) if !one_agent => x.as_str(),
        _ if one_agent => src,
        _ => "claude",
    };
    let (fixed, lists) = fixed_cost(&con, app, loader, &w, &a, &t, f_of(&kpi_range, "cost"))?;
    res.insert("fixed".to_string(), Value::Object(fixed.clone()));
    let mut recs: Vec<Rec> = Vec::new();
    // only a period with other agents and no Claude Code skips Claude's cards: without them nothing changes
    if agents.is_empty() || agents.iter().any(|x| x == "claude") {
        recs = recs::recommendations(
            &con, ctx, app, &wc, &a, &cutd_iso, &kpi_range, &c_expr, &t, ctx_expr,
        )?;
        recs.extend(recs::mcp_rec(&con, ctx, app, &wc, &a, &fixed)?);
        recs.extend(recs::unused_rec(&con, ctx, app, "claude", &fixed, &lists)?);
        let chain = recs::main_chain(&con, &wc, &a, &t)?;
        let cfg = read_config(app);
        if let Some(r) = recs::cache_miss_rec(ctx, app, &chain) {
            recs.push(r);
        }
        if let Some(r) = recs::tool_output_rec(&con, ctx, app, &wc, &a, &chain, &cfg)? {
            recs.push(r);
        }
        if let Some(r) = recs::ttl_rec(&con, ctx, app, &chain, &prices, &cfg)? {
            recs.push(r);
        }
        if let Some(r) = recs::error_loops_rec(&con, ctx, app, &wc, &a, &c_expr)? {
            recs.push(r);
        }
        if let Some(r) = recs::claude_md_rec(ctx, app, &fixed) {
            recs.push(r);
        }
        if let Some(r) = recs::reread_rec(&con, ctx, app, &wc, &a, &chain)? {
            recs.push(r);
        }
        recs.extend(recs::dynamic_recs(&con, ctx, app, &wc, &a, &c_expr, &t)?);
    }
    if src != "claude" {
        let wx = format!("{} AND src = 'codex'", w);
        recs.extend(recs::codex_recs(&con, ctx, app, &wx, &a, &t)?);
        // the other agents do not log what they load
        for x in agents.iter().filter(|x| *x == "codex" || *x == "pi") {
            let own = match x == loader {
                true => None,
                false => Some(fixed_cost(&con, app, x, &w, &a, &t, 0.0)?),
            };
            let (fixed, lists) = own.as_ref().map_or((&fixed, &lists), |(f, l)| (f, l));
            recs.extend(recs::unused_rec(&con, ctx, app, x, fixed, lists)?);
        }
        for x in ["opencode", "pi", "kilo", "commandcode"] {
            let wx = format!("{} AND src = '{}'", w, x);
            recs.extend(recs::agent_recs(&con, ctx, app, &wx, &a, &t, x)?);
        }
    }

    let mf = model_fit(&con, ctx, app, &wc, &a, &c_expr, &prices)?;
    add_fit(&mut sessions, &mf);
    if let Some(r) = mf.get("rec").filter(|v| py_truthy(v)) {
        if let Some(m) = r.as_object() {
            recs.push(m.clone());
        }
    }
    let first_row = db::q(&con, "SELECT MIN(day) FROM msgs", &[])?;
    let first_val = first_row
        .first()
        .and_then(|r| r.values().next().cloned())
        .filter(py_truthy);
    let span: i64 = match first_val {
        Some(v) => {
            let first = parse_date(&py_str_value(&v))
                .ok_or_else(|| format!("Invalid isoformat string: '{}'", py_str_value(&v)))?;
            let span_days = (today_date - first).num_days() + 1;
            1.max(days.min(span_days))
        }
        None => days,
    };
    recs::funnel(
        &con,
        ctx,
        app,
        &mut recs,
        span as f64,
        f_of(&kpi_range, "cost") / span as f64 * 7.0,
    )?;

    let now = Utc::now();
    let plan = plan_info(&con, ctx, app, &c_expr, tot_expr, &mut live, now)?;
    res.insert("live".to_string(), Value::Array(live));
    res.insert("plan".to_string(), Value::Object(plan));
    let model_objs: Vec<Obj> = models.clone();
    let unp_idx = unpriced_indices(&model_objs, &prices);
    let unpriced_rows: Vec<Value> = guessed_indices(&model_objs, &prices)
        .into_iter()
        .map(|i| Value::Object(models[i].clone()))
        .collect();
    res.insert("unpriced".to_string(), Value::Array(unpriced_rows));
    let src_keys: Vec<String> = match prices.get("_sources") {
        Some(Value::Object(m)) if !m.is_empty() => m.keys().cloned().collect(),
        _ => Vec::new(),
    };
    let mut filtered = Obj::new();
    for (k, v) in &prices {
        if !src_keys.contains(k) {
            filtered.insert(k.clone(), v.clone());
        }
    }
    let filtered_unp = unpriced_indices(&model_objs, &filtered);
    let unp_set: HashSet<usize> = unp_idx.iter().copied().collect();
    let litellm: Vec<Value> = filtered_unp
        .iter()
        .filter(|i| !unp_set.contains(i))
        .map(|i| models[*i].get("model").cloned().unwrap_or(Value::Null))
        .collect();
    res.insert("litellm".to_string(), Value::Array(litellm));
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
    res.insert("recs".to_string(), Value::Array(Vec::new()));
    res.insert("currency".to_string(), ctx.currency(app).to_value());
    res.insert("update".to_string(), update_info(app)?);
    if crate::demo::is_demo() {
        res.insert("demo".to_string(), Value::Bool(true));
    }
    res.insert("lang".to_string(), val_s(ctx.lang(app)));
    res.insert(
        "auto_apply".to_string(),
        Value::Bool(recs::auto_apply_on(Some(&con), app)?),
    );
    let notices = Value::Bool(crate::notices::on(&con)?);
    res.insert("notices".to_string(), notices);
    recs::attach_history(&con, &mut recs)?;
    // the history holds 7 days of every client: against another filter the trend would be noise
    if days != 7 || client != ALL || src != ALL {
        for x in recs.iter_mut() {
            x.insert("trend".to_string(), Value::Null);
        }
    }
    recs::attach_applied(&con, app, &mut recs)?;
    // the settings read and edited are those of one installation, the figures are of all of them
    let folders: Vec<String> = app
        .paths
        .every_projects_dir()
        .into_iter()
        .filter(|d| paths::is_dir(d))
        .collect();
    if folders.len() > 1 {
        for x in recs.iter_mut() {
            x.insert("can_apply".to_string(), Value::Bool(false));
        }
        res.insert(
            "claude_folders".to_string(),
            obj! {
                "read" => Value::Array(folders.iter().map(|d| val_s(d)).collect()),
                "settings" => val_s(&app.paths.settings),
            },
        );
    }
    recs::attach_benchmark(&con, &mut recs)?;
    recs::attach_benchmark_texts(ctx, app, &mut recs);
    res.insert("savings".to_string(), recs::savings(&con, &recs)?);
    let rf = recs_file_path(app, None);
    let sep = crate::paths::sep();
    let prefix = format!("{}{}", app.paths.home, sep);
    let recs_file = if let Some(rest) = rf.strip_prefix(&prefix) {
        format!("~{}{}", sep, rest)
    } else {
        rf
    };
    res.insert("recs_file".to_string(), val_s(&recs_file));
    res.insert(
        "chars_per_token".to_string(),
        val_f(db::chars_per_token(&con)?),
    );
    drop(con);
    res.insert(
        "recs".to_string(),
        Value::Array(recs.into_iter().map(Value::Object).collect()),
    );
    let ins = insights(ctx, app, &res);
    res.insert("insights".to_string(), Value::Array(ins));
    res.insert(
        "sessions".to_string(),
        Value::Array(sessions.into_iter().map(Value::Object).collect()),
    );
    Ok(res)
}
