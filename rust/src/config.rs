//! Read-once configuration (clients, currency, language), the App state and the per-request Ctx.

use crate::db;
use crate::paths::{tenv, Paths};
use crate::prices;
use crate::pyfmt::{pf, py_str_value, py_truthy, user_json, val_s, warn, Obj};
use chrono::NaiveDate;
use serde_json::Value;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

pub const ALL: &str = "all";
/// The agents a report can be narrowed to.
pub const SOURCES: [&str; 6] = ["claude", "codex", "opencode", "pi", "kilo", "commandcode"];

pub fn agent_name(src: &str) -> &'static str {
    match src {
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "kilo" => "Kilo Code",
        "commandcode" => "Command Code",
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
    /// What the browser's cookie must carry; kept in a file only this user can read.
    pub session: String,
    /// One-time codes that `tokenometro open` trades for that cookie.
    pub logins: Vec<String>,
}

pub struct App {
    pub paths: Paths,
    pub port: u16,
    pub version: String,
    pub repo: String,
    pub clients: Vec<(String, Vec<String>)>,
    pub projects_cfg: Vec<(String, Vec<String>)>,
    /// The cut date of clients.json or TOKENOMETRO_CUT, when it is a valid one.
    pub cut_configured: Option<String>,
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
    pub data_cache: Mutex<crate::data::Cache>,
}

pub fn token_hex16() -> String {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).expect("no source of randomness");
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
    let raw = user_json(std::path::Path::new(&paths.clients_file)).unwrap_or_default();
    let mut clients = Vec::new();
    let mut projects = Vec::new();
    clean_group(raw.get("clients"), &mut clients);
    clean_group(raw.get("projects"), &mut projects);
    (clients, projects, raw)
}

/// A fragment ends at a folder boundary: "/work/acme" is not "/work/acme-old".
fn has_fragment(path: &str, frag: &str, sep: char) -> bool {
    frag.ends_with(sep)
        || path.ends_with(frag)
        || path.contains(&format!("{frag}{sep}"))
        // a subfolder, in the dashed form too
        || (sep == '-' && path.contains(&format!("{frag}/")))
}

/// First group whose fragment appears in the path, also in its dashed form.
pub fn match_group(groups: &[(String, Vec<String>)], cwd: &str) -> Option<String> {
    let windows = cwd.contains('\\') || cwd.as_bytes().get(1) == Some(&b':');
    // Windows and macOS do not tell folder names apart by case
    let fold = |s: &str| {
        let s = s.replace('\\', "/");
        if windows || cwd.starts_with("/Users/") {
            s.to_lowercase()
        } else {
            s
        }
    };
    let c = fold(cwd);
    for (name, frags) in groups {
        for f in frags {
            let f = fold(f);
            if !f.is_empty()
                && (c.contains(&f) && has_fragment(&c, &f, '/')
                    || !c.contains('/')
                        && has_fragment(&c, &f.replace('/', "-"), '-')
                        && c.contains(&f.replace('/', "-")))
            {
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
    let flat = p.replace('\\', "/");
    let lower = flat.to_lowercase();
    // Claude's scratch folders: /tmp on Linux, /private/tmp on macOS, the user's Temp on Windows
    if flat.starts_with("/tmp/claude-")
        || flat.starts_with("/private/tmp/claude-")
        || lower.contains("/appdata/local/temp/claude/")
    {
        return ctx
            .tr(app, "(Claude scratchpad)", "(scratchpad de Claude)")
            .to_string();
    }
    let home = app.paths.home.replace('\\', "/");
    let home = home.trim_end_matches('/');
    let windows = home.as_bytes().get(1) == Some(&b':');
    let inside = !home.is_empty()
        && flat.get(..home.len()).is_some_and(|start| {
            if windows {
                start.eq_ignore_ascii_case(home)
            } else {
                start == home
            }
        })
        && matches!(flat.as_bytes().get(home.len()), None | Some(b'/'));
    if inside {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

/// Recompute each session's client (after ingesting or when the clients file changes).
pub fn reclassify(con: &rusqlite::Connection, app: &App) -> Result<(), String> {
    let rows = db::q(
        con,
        // by month: going on with a session for another client leaves the months already billed alone
        "SELECT session || char(31) || substr(day, 1, 7) session, project, COUNT(*) FROM msgs GROUP BY 1, 2",
        &[],
    )?;
    let groups = session_groups(app, &rows);
    // one commit for all the updates; a caller already inside a transaction keeps its own
    let tx = if con.is_autocommit() {
        Some(con.unchecked_transaction().map_err(|e| e.to_string())?)
    } else {
        None
    };
    for (key, (cl, _p)) in groups {
        let (sid, month) = key.split_once('\u{1f}').unwrap_or((&key, ""));
        for t in ["msgs", "tools", "prompts"] {
            db::exec(
                con,
                &format!(
                    "UPDATE {} SET client=? WHERE session=? AND substr(day, 1, 7)=? AND client IS NOT ?",
                    t
                ),
                &[db::s(&cl), db::s(sid), db::s(month), db::s(&cl)],
            )?;
        }
    }
    if let Some(tx) = tx {
        tx.commit().map_err(|e| e.to_string())?;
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
    // read again: the CLI and a server started before an edit must classify the same database alike
    let (clients, projects_cfg, _) = load_groups(&app.paths);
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
        // `rest`: what a folder of no group counts for; None leaves it out of the vote
        let pick = |groups: &[(String, Vec<String>)], rest: Option<&str>| -> Option<String> {
            let mut score: Vec<(String, i64)> = Vec::new();
            for (cwd, n) in &cs {
                let other = rest.filter(|_| !cwd.is_empty()).map(str::to_string);
                if let Some(g) = match_group(groups, cwd).or(other) {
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
        let cl = pick(&clients, Some(OTHERS)).unwrap_or_else(|| OTHERS.to_string());
        let pr = pick(&projects_cfg, None).unwrap_or_else(|| short_path(app, &Ctx::new(), top_cwd));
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
    /// Worked out on each call, so a server left running keeps "7 days ago" current.
    pub fn cut_default(&self) -> String {
        self.cut_configured.clone().unwrap_or_else(|| days_ago(7))
    }

    pub fn new() -> App {
        let paths = Paths::new();
        let (clients, projects_cfg, cfg_raw) = load_groups(&paths);
        let cut_cfg = cfg_raw
            .get("cut")
            .filter(|v| py_truthy(v))
            .map(py_str_value)
            .unwrap_or_default();
        let cut = tenv("CUT", &cut_cfg);
        let cut_configured = (!cut.is_empty()).then_some(cut).filter(|c| {
            let ok = crate::timeutil::parse_date(c).is_some();
            if !ok {
                warn(&format!(
                    "cut date \"{c}\" is not YYYY-MM-DD; using 7 days ago"
                ));
            }
            ok
        });
        let (eur_rate, cur_default, eur_date) = prices::currency_cfg(&paths);
        let lang_default = {
            let l: String = tenv("LANG", "en").to_lowercase().chars().take(2).collect();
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
            cut_configured,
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
                session: String::new(),
                logins: Vec::new(),
            }),
            stop: std::sync::atomic::AtomicBool::new(false),
            quit_sent: AtomicU64::new(0),
            data_cache: Default::default(),
        }
    }

    pub fn client_names(&self) -> Vec<String> {
        load_groups(&self.paths)
            .0
            .into_iter()
            .map(|(k, _)| k)
            .collect()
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
