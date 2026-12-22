//! Read-once configuration (clients, currency, language), the App state and the per-request Ctx.

use crate::db;
use crate::paths::{tenv, Paths};
use crate::prices;
use crate::pyfmt::{pf, py_str_value, py_truthy, read_json, val_s, Obj};
use chrono::NaiveDate;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const ALL: &str = "all";
/// The agents a report can be narrowed to.
pub const SOURCES: [&str; 3] = ["claude", "codex", "opencode"];

pub fn agent_name(src: &str) -> &'static str {
    match src {
        "codex" => "Codex",
        "opencode" => "OpenCode",
        _ => "Claude Code",
    }
}

pub const OTHERS: &str = "otros";

#[derive(Clone, Debug)]
pub struct Currency {
    pub code: String,
    pub sym: String,
    pub rate: f64,
    pub eur_rate: f64,
    pub eur_date: String,
}

impl Currency {
    pub fn to_value(&self) -> Value {
        crate::obj!(
            "code" => val_s(&self.code),
            "sym" => val_s(&self.sym),
            "rate" => crate::pyfmt::val_f(self.rate),
            "eur_rate" => crate::pyfmt::val_f(self.eur_rate),
            "eur_date" => val_s(&self.eur_date),
        )
    }
}

/// Per-request language and currency (Python's threading.local). Never global.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    lang: Option<String>,
    cur: Option<String>,
}

impl Ctx {
    pub fn new() -> Ctx {
        Ctx::default()
    }

    pub fn set_lang(&mut self, code: &str, app: &App) {
        self.lang = Some(
            if code == "en" || code == "es" {
                code
            } else {
                &app.lang_default
            }
            .to_string(),
        );
    }

    pub fn lang<'a>(&'a self, app: &'a App) -> &'a str {
        match &self.lang {
            Some(c) => c.as_str(),
            None => app.lang_default.as_str(),
        }
    }

    pub fn tr<'a>(&'a self, app: &'a App, en: &'a str, es: &'a str) -> &'a str {
        if self.lang(app) == "es" {
            es
        } else {
            en
        }
    }

    pub fn is_es(&self, app: &App) -> bool {
        self.lang(app) == "es"
    }

    pub fn trf(&self, app: &App, en: String, es: String) -> String {
        if self.lang(app) == "es" {
            es
        } else {
            en
        }
    }

    pub fn set_currency(&mut self, code: &str, app: &App) {
        let ok = code == "USD" || (code == "EUR" && app.eur_rate > 0.0);
        self.cur = Some(if ok { code } else { &app.cur_default }.to_string());
    }

    pub fn currency(&self, app: &App) -> Currency {
        let code = match &self.cur {
            Some(c) => c.clone(),
            None => app.cur_default.clone(),
        };
        Currency {
            sym: if code == "EUR" {
                "€".to_string()
            } else {
                "$".to_string()
            },
            rate: if code == "EUR" { app.eur_rate } else { 1.0 },
            eur_rate: app.eur_rate,
            eur_date: app.eur_date.clone(),
            code,
        }
    }

    pub fn sym(&self, app: &App) -> String {
        self.currency(app).sym
    }

    /// Fixed decimals; decimal comma in Spanish.
    pub fn fnum(&self, app: &App, v: f64, d: usize) -> String {
        let t = pf(v, d);
        if self.lang(app) == "es" {
            t.replace('.', ",")
        } else {
            t
        }
    }

    pub fn money(&self, app: &App, v: f64, d: usize) -> String {
        let c = self.currency(app);
        format!("{} {}", self.fnum(app, v * c.rate, d), c.sym)
    }
}

pub struct IngestState {
    pub last_ingest: f64,
    pub errors: Vec<(String, String)>,
    pub warned: Vec<(String, String)>,
}

pub struct Tokens {
    pub page: String,
    pub control: Option<String>,
}

pub struct App {
    pub paths: Paths,
    pub port: u16,
    pub version: String,
    pub repo: String,
    pub clients: Vec<(String, Vec<String>)>,
    pub projects_cfg: Vec<(String, Vec<String>)>,
    pub cut_default: String,
    pub eur_rate: f64,
    pub cur_default: String,
    pub eur_date: String,
    pub lang_default: String,
    pub cost_warn: f64,
    pub ingest_lock: Mutex<()>,
    pub ingest_state: Mutex<IngestState>,
    pub schema: Mutex<Option<(String, i64)>>,
    pub tokens: Mutex<Tokens>,
    pub stop: std::sync::atomic::AtomicBool,
    pub quit_sent: AtomicU64,
}

pub fn token_hex16() -> String {
    let mut buf = [0u8; 16];
    let _ = getrandom::fill(&mut buf);
    buf.iter().map(|b| format!("{:02x}", b)).collect()
}

/// hmac.compare_digest for two str encodings (constant time in practice).
pub fn compare_digest(a: &[u8], b: &[u8]) -> bool {
    let n = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}
fn clean_group(v: Option<&Value>, out: &mut Vec<(String, Vec<String>)>) {
    let Some(Value::Object(d)) = v else { return };
    for (k, val) in d {
        if k.starts_with('_') {
            continue;
        }
        let items: Vec<String> = match val {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a.iter().map(py_str_value).collect(),
            _ => continue,
        };
        out.push((k.clone(), items));
    }
}

fn load_groups(paths: &Paths) -> (Vec<(String, Vec<String>)>, Vec<(String, Vec<String>)>, Obj) {
    let raw = match read_json(std::path::Path::new(&paths.clients_file)) {
        Ok(Value::Object(m)) => m,
        _ => Obj::new(),
    };
    let mut clients = Vec::new();
    let mut projects = Vec::new();
    clean_group(raw.get("clients"), &mut clients);
    clean_group(raw.get("projects"), &mut projects);
    (clients, projects, raw)
}

/// First group whose fragment appears in the path, also in its dashed form.
pub fn match_group(groups: &[(String, Vec<String>)], cwd: &str) -> Option<String> {
    let c = cwd;
    for (name, frags) in groups {
        for f in frags {
            if !f.is_empty() && (c.contains(f.as_str()) || c.contains(&f.replace('/', "-"))) {
                return Some(name.clone());
            }
        }
    }
    None
}

pub fn client_of(app: &App, cwd: &str) -> String {
    match_group(&app.clients, cwd).unwrap_or_else(|| OTHERS.to_string())
}

pub fn short_path(app: &App, ctx: &Ctx, p: &str) -> String {
    let p = p.replace(&app.paths.home, "~");
    if p.starts_with("/tmp/claude-") {
        ctx.tr(app, "(Claude scratchpad)", "(scratchpad de Claude)")
            .to_string()
    } else {
        p
    }
}

/// Recompute each session's client (after ingesting or when the clients file changes).
pub fn reclassify(con: &rusqlite::Connection, app: &App) -> Result<(), String> {
    let rows = db::q(
        con,
        "SELECT session, project, COUNT(*) FROM msgs GROUP BY session, project",
        &[],
    )?;
    let groups = session_groups(app, &rows);
    for (sid, (cl, _p)) in groups {
        for t in ["msgs", "tools", "prompts"] {
            db::exec(
                con,
                &format!(
                    "UPDATE {} SET client=? WHERE session=? AND client IS NOT ?",
                    t
                ),
                &[db::s(&cl), db::s(&sid), db::s(&cl)],
            )?;
        }
    }
    Ok(())
}

fn py_key(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "None".to_string(),
        Some(x) => py_str_value(x),
    }
}

/// rows: (session, cwd, message count). Each session counts entirely for one client and one project.
pub fn session_groups(app: &App, rows: &[Obj]) -> Vec<(String, (String, String))> {
    let mut per: Vec<(String, Vec<(String, i64)>)> = Vec::new();
    let mut idx = std::collections::HashMap::new();
    for r in rows {
        let sid = py_key(r.get("session"));
        let cwd = match r.get("project") {
            Some(v) if py_truthy(v) => py_str_value(v),
            _ => String::new(),
        };
        let n = r.get("COUNT(*)").and_then(|v| v.as_i64()).unwrap_or(0);
        let pos = *idx.entry(sid.clone()).or_insert_with(|| {
            per.push((sid.clone(), Vec::new()));
            per.len() - 1
        });
        per[pos].1.push((cwd, n));
    }
    let mut out = Vec::new();
    for (sid, cs) in per {
        let pick = |groups: &[(String, Vec<String>)]| -> Option<String> {
            let mut score: Vec<(String, i64)> = Vec::new();
            for (cwd, n) in &cs {
                if let Some(g) = match_group(groups, cwd) {
                    if let Some(pos) = score.iter().position(|(name, _)| *name == g) {
                        score[pos].1 += *n;
                    } else {
                        score.push((g, *n));
                    }
                }
            }
            let mut best: Option<&(String, i64)> = None;
            for e in &score {
                if best.map(|b| e.1 > b.1).unwrap_or(true) {
                    best = Some(e);
                }
            }
            best.map(|(name, _)| name.clone())
        };
        let mut top_cwd: &str = "";
        let mut top_n: Option<i64> = None;
        for (cwd, n) in &cs {
            if top_n.map(|t| *n > t).unwrap_or(true) {
                top_n = Some(*n);
                top_cwd = cwd;
            }
        }
        let cl = pick(&app.clients).unwrap_or_else(|| OTHERS.to_string());
        let pr = pick(&app.projects_cfg).unwrap_or_else(|| short_path(app, &Ctx::new(), top_cwd));
        out.push((sid, (cl, pr)));
    }
    out
}

/// _ver: tuple of the first 3 integers found.
pub fn version_tuple(v: &str) -> Vec<i64> {
    let re = regex::Regex::new(r"[0-9]+").unwrap();
    re.find_iter(v)
        .take(3)
        .filter_map(|m| m.as_str().parse().ok())
        .collect()
}

/// ISO date of today minus n days.
pub fn days_ago(n: i64) -> String {
    (crate::timeutil::today_local() - chrono::Duration::days(n))
        .format("%Y-%m-%d")
        .to_string()
}

impl App {
    pub fn new() -> App {
        let paths = Paths::new();
        let (clients, projects_cfg, cfg_raw) = load_groups(&paths);
        let cut_cfg = match cfg_raw.get("cut") {
            Some(v) if py_truthy(v) => py_str_value(v),
            _ => (crate::timeutil::today_local() - chrono::Duration::days(7))
                .format("%Y-%m-%d")
                .to_string(),
        };
        let cut_default = tenv("CUT", &cut_cfg);
        let (eur_rate, cur_default, eur_date) = prices::currency_cfg(&paths);
        let lang_default = {
            let l = tenv("LANG", "en").to_lowercase();
            if l == "es" {
                "es".to_string()
            } else {
                "en".to_string()
            }
        };
        let cost_warn: f64 = tenv("COST_WARN", "50").parse().unwrap_or(50.0);
        let port: u16 = tenv("PORT", "7878").parse().unwrap_or(7878);
        App {
            paths,
            port,
            version: env!("CARGO_PKG_VERSION").to_string(),
            repo: "Jaferdi/tokenometro".to_string(),
            clients,
            projects_cfg,
            cut_default,
            eur_rate,
            cur_default,
            eur_date,
            lang_default,
            cost_warn,
            ingest_lock: Mutex::new(()),
            ingest_state: Mutex::new(IngestState {
                last_ingest: 0.0,
                errors: Vec::new(),
                warned: Vec::new(),
            }),
            schema: Mutex::new(None),
            tokens: Mutex::new(Tokens {
                page: token_hex16(),
                control: None,
            }),
            stop: std::sync::atomic::AtomicBool::new(false),
            quit_sent: AtomicU64::new(0),
        }
    }

    pub fn client_names(&self) -> Vec<String> {
        self.clients.iter().map(|(k, _)| k.clone()).collect()
    }

    pub fn today(&self) -> NaiveDate {
        crate::timeutil::today_local()
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
fn _unused(
    _: Ordering,
    _: DateTimeAlias,
    _: &HashSet<u8>,
    _: fn(f64, usize) -> f64,
    _: fn(&Value) -> Option<f64>,
    _: fn(&str) -> Value,
) {
}
#[allow(dead_code)]
type DateTimeAlias = chrono::DateTime<chrono::Utc>;
#[allow(dead_code)]
fn _more_unused(
    _: fn(&str) -> String,
    _: fn(&str) -> Vec<(String, String)>,
    _: fn(&str) -> String,
) {
}
